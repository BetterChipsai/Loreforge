//! The Discord recorder in the server (ADR-165): a bot of the group's own that records a voice
//! channel, one file per person, to `DATA_DIR/recordings`.
//!
//! The bot itself is the crate `loreforge_recorder`. This module keeps it in step with what the DM
//! set: it runs while the module's row says so and a token is saved ([`DiscordRecorder::refresh`],
//! called after every change), from [`DiscordRecorder::begin`] at the server's start until the
//! server stops. A restart during a recording pauses it: the bot goes on with it when it is back
//! soon enough.
//!
//! The recordings don't need the bot: they can be listed, played, downloaded and removed while it
//! is switched off. Other parts of the server read them through [`DiscordRecorder::finished`] and
//! [`DiscordRecorder::open`].

use std::fs::File;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use loreforge_recorder::{
    API, Application, Connection, Limits, Net, Options, Recorder, Recording, RestError, Status, Store, Token,
    Track, check,
};
use uuid::Uuid;

use crate::app::AppState;
use crate::config::Config;
use crate::db::Db;
use crate::repo::modules;
use crate::update::Updates;

pub mod token;
pub mod zip;

/// The folder of the recordings in the data directory.
pub const FOLDER: &str = "recordings";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The recorder on the application state. Cheap to clone; every clone shares the same bot.
#[derive(Clone)]
pub struct DiscordRecorder {
    inner: Arc<Inner>,
}

struct Inner {
    data_dir: PathBuf,
    store: Store,
    updates: Updates,
    discord: Mutex<Net>,
    limits: Mutex<Limits>,
    bot: Mutex<Option<Running>>,
    /// Held while the bot is started or stopped. `true` once the server stops: then it stays off.
    turn: Arc<tokio::sync::Mutex<bool>>,
}

#[derive(Clone)]
struct Running {
    token: Token,
    bot: Arc<Recorder>,
}

impl std::fmt::Debug for DiscordRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscordRecorder")
            .field("running", &lock(&self.inner.bot).is_some())
            .finish_non_exhaustive()
    }
}

/// Why a recording can't be removed.
#[derive(Debug, thiserror::Error)]
pub enum RemoveError {
    #[error("the recording is still running")]
    Running,
    #[error("the recording can't be removed: {0}")]
    Io(#[from] io::Error),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DiscordRecorder {
    /// Connects to nothing yet.
    pub fn new(config: &Config, updates: &Updates) -> Self {
        Self {
            inner: Arc::new(Inner {
                data_dir: config.data_dir.clone(),
                store: Store::new(config.data_dir.join(FOLDER)),
                updates: updates.clone(),
                discord: Mutex::new(discord(&dev_address().unwrap_or_else(|| API.to_owned()))),
                limits: Mutex::new(Limits::default()),
                bot: Mutex::new(None),
                turn: Arc::default(),
            }),
        }
    }

    /// Talks to a stand-in for Discord at `api`, an `http://` address (tests).
    pub fn use_discord(&self, api: &str) {
        *lock(&self.inner.discord) = discord(api);
    }

    /// Other limits for the bot that is started next (tests).
    pub fn set_limits(&self, limits: Limits) {
        *lock(&self.inner.limits) = limits;
    }

    /// For the life of the server: ends the recordings a crash cut off, signs the bot in if it is
    /// switched on, and signs it out when the server stops. Call it once, before the server takes
    /// requests: a change a DM makes waits for it.
    pub fn begin(&self, state: &AppState) {
        let Ok(turn) = Arc::clone(&self.inner.turn).try_lock_owned() else {
            return;
        };
        let (this, db, shutdown) = (self.clone(), state.db.clone(), state.shutdown.clone());
        tokio::spawn(async move {
            this.settle(&db).await;
            drop(turn);
            shutdown.cancelled().await;
            this.finish().await;
        });
    }

    /// Makes the bot what the switch and the saved token say. Switching it off, or another token,
    /// ends a recording that runs; its files are finished first.
    pub async fn refresh(&self, db: &Db) {
        let (this, db) = (self.clone(), db.clone());
        // On a task of its own: a request that goes away can't leave it half done.
        let task = tokio::spawn(async move {
            let turn = Arc::clone(&this.inner.turn).lock_owned().await;
            if !*turn {
                this.settle(&db).await;
            }
        });
        if let Err(err) = task.await {
            tracing::error!(error = %err, "the Discord recorder could not be switched");
        }
    }

    /// Call it with `turn` held.
    async fn settle(&self, db: &Db) {
        let wanted = self.wanted(db).await;
        let running = lock(&self.inner.bot).clone();
        if let Some(running) = &running {
            let refused = matches!(running.bot.status().connection, Connection::Refused(_));
            if wanted.as_ref() == Some(&running.token) && !refused {
                return;
            }
            running.bot.close(true).await;
            *lock(&self.inner.bot) = None;
        }
        let Some(token) = wanted else {
            // With no bot to go on with them, recordings that were cut off end here. A bot does it
            // itself, and tells the people in the channel.
            let store = self.inner.store.clone();
            let _ = tokio::task::spawn_blocking(move || store.tidy(Duration::ZERO)).await;
            return;
        };
        let (disk, installing) = (self.inner.updates.clone(), self.inner.updates.clone());
        let bot = Recorder::start(Options {
            net: lock(&self.inner.discord).clone(),
            token: token.clone(),
            store: self.inner.store.clone(),
            limits: *lock(&self.inner.limits),
            free_space: Arc::new(move || disk.disk().free_bytes),
            may_record: Arc::new(move || !installing.installing()),
        });
        *lock(&self.inner.bot) = Some(Running {
            token,
            bot: Arc::new(bot),
        });
    }

    /// The token to sign in with, if the bot is to run.
    async fn wanted(&self, db: &Db) -> Option<Token> {
        match modules::recorder_enabled(&db.reader).await {
            Ok(true) => {}
            Ok(false) => return None,
            Err(err) => {
                tracing::error!(error = %err, "could not read whether the Discord recorder is on");
                return None;
            }
        }
        match token::read(&self.inner.data_dir) {
            Ok(token) => token,
            Err(err) => {
                tracing::error!(error = %err, "the Discord recorder stays off");
                None
            }
        }
    }

    /// Signs the bot out for good: the server stops. A recording that runs is only paused.
    pub async fn finish(&self) {
        let mut stopped = self.inner.turn.lock().await;
        *stopped = true;
        let running = lock(&self.inner.bot).take();
        if let Some(running) = running {
            running.bot.close(false).await;
        }
    }

    /// Who a token belongs to, or why Discord refuses it.
    pub async fn check(&self, token: Token) -> Result<Application, RestError> {
        let net = lock(&self.inner.discord).clone();
        check(net, token).await
    }

    /// What the bot is doing. `None` while it is off.
    pub fn status(&self) -> Option<Status> {
        lock(&self.inner.bot).as_ref().map(|running| running.bot.status())
    }

    /// Whether a recording is running, or about to go on after a restart.
    pub fn recording(&self) -> bool {
        self.status()
            .is_some_and(|status| status.recording.is_some() || status.cut_off)
    }

    fn bot(&self) -> Option<Arc<Recorder>> {
        lock(&self.inner.bot)
            .as_ref()
            .map(|running| Arc::clone(&running.bot))
    }

    /// Lets the bot be added to servers for an hour. `false` while it is off.
    pub fn invite(&self) -> bool {
        self.bot().map(|bot| bot.invite()).is_some()
    }

    /// Takes the bot off a server.
    pub fn leave(&self, server: u64) {
        if let Some(bot) = self.bot() {
            bot.leave(server);
        }
    }

    /// Ends the recording that runs and waits until its files are finished.
    pub async fn stop(&self) {
        let Some(bot) = self.bot() else { return };
        let mut status = bot.watch();
        bot.stop();
        let ended = status.wait_for(|status| status.recording.is_none());
        // The page shows how it goes on; a long recording takes a while to finish.
        let _ = tokio::time::timeout(Duration::from_secs(10), ended).await;
    }

    /// The finished recordings, the newest first.
    pub async fn finished(&self) -> Vec<Recording> {
        let store = self.inner.store.clone();
        let mut recordings = tokio::task::spawn_blocking(move || store.list())
            .await
            .unwrap_or_default();
        recordings.retain(|recording| recording.ended_at.is_some());
        recordings
    }

    /// A finished recording.
    pub async fn get(&self, id: Uuid) -> Option<Recording> {
        let store = self.inner.store.clone();
        tokio::task::spawn_blocking(move || store.get(id))
            .await
            .ok()
            .flatten()
            .filter(|recording| recording.ended_at.is_some())
    }

    /// One person's sound in a finished recording: an Ogg Opus file. `None` if there is no such
    /// recording or person.
    pub async fn open(&self, id: Uuid, user: u64) -> io::Result<Option<(Track, File)>> {
        let Some(recording) = self.get(id).await else {
            return Ok(None);
        };
        let Some(track) = recording.tracks.into_iter().find(|track| track.user == user) else {
            return Ok(None);
        };
        let store = self.inner.store.clone();
        let opened = tokio::task::spawn_blocking(move || store.open(id, user))
            .await
            .map_err(io::Error::other)?;
        match opened {
            Ok(file) => Ok(Some((track, file))),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Removes a recording and its files. `false` if there is none.
    pub async fn remove(&self, id: Uuid) -> Result<bool, RemoveError> {
        let store = self.inner.store.clone();
        tokio::task::spawn_blocking(move || match store.get(id) {
            Some(recording) if recording.ended_at.is_none() => Err(RemoveError::Running),
            Some(_) => Ok(store.remove(id)?),
            None => Ok(false),
        })
        .await
        .map_err(io::Error::other)?
    }
}

/// The way to Discord. Its voice servers can't be reached through a proxy, so nothing uses one.
fn discord(api: &str) -> Net {
    let client = crate::net::client_builder()
        .https_only(!api.starts_with("http://"))
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .expect("the client has a TLS configuration and no other option that can fail");
    Net::new(client, Arc::new(crate::net::tls_config()), api)
}

/// `LOREFORGE_DEV_DISCORD_URL`, in `dev-tools` builds only (development and end-to-end tests, never
/// the release image): the `http` address of a stand-in for Discord's API. A release build has no
/// code that reads it, so no setting can send the token or a recording anywhere else.
#[cfg(feature = "dev-tools")]
fn dev_address() -> Option<String> {
    const ENV: &str = "LOREFORGE_DEV_DISCORD_URL";
    let address = std::env::var(ENV).ok()?;
    if address.starts_with("http://127.0.0.1:") || address.starts_with("http://localhost:") {
        tracing::warn!("the Discord recorder talks to a stand-in, not to Discord ({ENV})");
        Some(address)
    } else {
        tracing::warn!("{ENV} can't be used, so the Discord recorder reaches nothing");
        Some("http://127.0.0.1:1".to_owned())
    }
}

#[cfg(not(feature = "dev-tools"))]
fn dev_address() -> Option<String> {
    None
}
