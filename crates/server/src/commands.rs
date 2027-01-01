//! Implementations of the CLI subcommands.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use loreforge_domain::accounts::{DisplayName, Role, Username, validate_password};
use loreforge_domain::brand::brand;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

use crate::app::{AppState, build_router};
use crate::auth::limits::RateLimitConfig;
use crate::auth::password::Passwords;
use crate::auth::recovery::RecoveryKey;
use crate::auth::tokens::Token;
use crate::backup::{self, BackupError};
use crate::cli::{BackupArgs, CreateUserArgs, PreflightArgs, ResetPasswordArgs, RestoreArgs, RoleArg};
use crate::clock::{DAY_MS, now_ms};
use crate::config::Config;
use crate::db::{Db, DbError};
use crate::http::ApiError;
use crate::repo::{api_tokens, recovery_keys, resets, sessions, users};
use crate::serve_lock::{self, Acquired, ServeLockError};
use crate::services::accounts::{NewAccount, insert_account};
use crate::update;
use crate::update::command_lock::{self, CommandLockError};
use crate::update::launcher::{ENV_LAUNCHED, UPDATE_IN_PROGRESS, is_launched};
use crate::update::layout::Layout;
use crate::update::trial::{self, Trial, TrialError};

#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    #[error(transparent)]
    Db(#[from] DbError),
    /// `serve` or `restore` found a server on its data directory, or couldn't take the lock.
    #[error(transparent)]
    ServeLock(#[from] ServeLockError),
    /// An update on trial didn't pass its self-check, or couldn't confirm.
    #[error(transparent)]
    Trial(#[from] TrialError),
    #[error("could not listen on {addr}: {source}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },
    #[error("server error: {0}")]
    Serve(#[source] std::io::Error),
    #[error("{0}")]
    Input(String),
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<ApiError> for CommandError {
    fn from(err: ApiError) -> Self {
        Self::Input(err.message().to_owned())
    }
}

impl From<loreforge_domain::accounts::AccountInputError> for CommandError {
    fn from(err: loreforge_domain::accounts::AccountInputError) -> Self {
        Self::Input(err.to_string())
    }
}

/// How `serve` ended without an error.
#[derive(Debug)]
pub enum Served {
    /// Stopped by SIGTERM or Ctrl+C.
    Stopped,
    /// Stopped to restart: `main` execs the image's binary again ([`update::apply::Restart`]).
    Restart(update::apply::Restart),
}

/// `loreforge serve`: runs the HTTP server until SIGTERM or Ctrl+C, or until an update's install
/// asks to restart. Requests in flight then get [`DRAIN_TIMEOUT`] to finish.
///
/// `lock` is this process's hold on `DATA_DIR/.serve.lock` ([`serve_lock`]), taken before the
/// database is opened (and before the update launcher looked at `DATA_DIR`), so a second server on
/// the same data directory refuses to start. The caller keeps it until the runtime has shut down:
/// a request the drain stopped waiting for may still use the data directory until then.
///
/// An update on trial ([`trial`]) starts its watchdog first, and checks itself through the router
/// and confirms before the server accepts a connection. Any other server refuses to start while a
/// trial is pending ([`trial::ensure_no_trial`]). Every start tidies `DATA_DIR/updates` once the
/// database is open ([`trial::reconcile`]).
///
/// An install that is ready ([`update::apply`]) stops the server the way a signal does; then, with
/// requests drained and the background work stopped, the install takes its rollback snapshot on
/// the writer connection and commits, and `serve` returns [`Served::Restart`]. A signal that comes
/// first gives the install up instead, and so does one that comes before the commit, also while
/// the snapshot is taken; one that comes after it stops the server rather than restarting it
/// ([`update::apply::finish`], and `main` once the runtime has shut down).
pub async fn serve(config: Config, lock: &Acquired) -> Result<Served, CommandError> {
    let trial = Trial::begin(&config.data_dir)?;
    trial::ensure_no_trial(
        &Layout::new(&config.data_dir),
        trial.as_ref().map(Trial::version),
        is_launched(std::env::var_os(ENV_LAUNCHED).as_deref()),
    )?;
    warn_if_unlocked(lock, &config);
    // A cloud key file left half written by a crash holds a key: it goes before anything is served.
    crate::chat::cloud::remove_stale_partial(&config.data_dir);
    crate::recorder::token::remove_stale_partial(&config.data_dir);
    // Made by the server's user before any command could make it as another.
    if let Err(err) = command_lock::create(&config.data_dir) {
        tracing::warn!(error = %err, "could not create the lock commands hold while they use the database");
    }
    if !config.uses_tls() && !config.is_loopback() {
        tracing::warn!(
            public_url = %config.public_url,
            "PUBLIC_URL uses plain http on a non-local host: session cookies cannot be marked Secure. \
             Serve {} behind TLS (for example with the Caddy setup in the README).",
            brand().product_name
        );
    }

    let db = Db::open(&config.database_path()).await?;
    reconcile_updates(&config.data_dir);
    // Listen before anything starts in the background, so a taken port stops the server while
    // nothing has started yet.
    let bind_addr = config.bind_addr;
    let listener = TcpListener::bind(bind_addr)
        .await
        .map_err(|source| CommandError::Bind {
            addr: bind_addr,
            source,
        })?;
    let shutdown = CancellationToken::new();
    // However `serve` returns, an error included, the background work stops.
    let _stop_background = shutdown.clone().drop_guard();
    let public_url = config.public_url.clone();
    let public_origin = config.public_origin.clone();
    let state = AppState::with_rate_limits(config, db.clone(), shutdown.clone(), rate_limits());
    let app = build_router(state.clone());
    // A new version confirms before it serves anything: once it has, a rollback is no longer
    // possible, and nothing it served can be lost.
    if let Some(trial) = trial {
        trial.check(&app).await?;
        trial.confirm(&state.config.data_dir, now_ms())?;
    }

    // First run (SPEC §3): only the logged link can create the first DM account.
    if users::count(&db.reader).await? == 0 {
        let token = state.setup.arm();
        tracing::warn!(
            "No accounts exist yet. Create the first DM account here: {public_origin}/setup#token={}",
            token.raw()
        );
    }
    // Uploads cut off by a crash or shutdown leave their spool files behind; none is in flight now.
    state.assets.clear_spool().await;
    crate::backup::clear_scratch(&state.config.data_dir).await;
    // Map images whose processing was cut off start again; files no image needs go.
    if let Err(err) = crate::maps::resume(&state).await {
        tracing::warn!(code = err.code(), "could not resume map image processing");
    }
    // A change the DM confirmed that was cut off by a crash left its card `running`: it failed.
    match crate::repo::chat::sweep_running(&db.writer).await {
        Ok(0) => {}
        Ok(count) => tracing::warn!(count, "chat changes cut off by a restart were marked failed"),
        Err(err) => tracing::warn!(error = %err, "could not mark cut-off chat changes failed"),
    }
    let updates = state.updates.clone();
    let chat = state.chat.clone();
    let recorder = state.recorder.clone();
    recorder.begin(&state);
    spawn_housekeeping(state);
    // The address actually bound: with port 0 the system picks the port.
    let addr = listener.local_addr().unwrap_or(bind_addr);
    tracing::info!(%addr, url = %public_url, "listening");

    // SIGTERM or Ctrl+C, listened for until the process ends: one that comes once a restart is
    // under way is still a stop asked for (tokio never gives a signal back to its default).
    let stop_asked = CancellationToken::new();
    tokio::spawn({
        let stop_asked = stop_asked.clone();
        async move {
            shutdown_signal().await;
            stop_asked.cancel();
        }
    });
    let signal = shutdown.clone();
    let restart = updates.restart_requested();
    let (stopped_by, cause) = tokio::sync::oneshot::channel();
    let result = serve_until(
        listener,
        app,
        {
            let stop_asked = stop_asked.clone();
            async move {
                let to_restart = tokio::select! {
                    biased;
                    () = stop_asked.cancelled() => {
                        tracing::info!("shutting down");
                        false
                    }
                    () = restart => {
                        tracing::info!("restarting to install the update");
                        true
                    }
                };
                signal.cancel();
                let _ = stopped_by.send(to_restart);
            }
        },
        DRAIN_TIMEOUT,
    )
    .await;

    shutdown.cancel();
    // Turns whose client left are not held back by the drain: they store their partial answer
    // before the database closes. The recorder's bot has been signing out since the stop was asked
    // for: a recording that runs is written out, to go on with after a restart.
    let (_, recorder_done) = tokio::join!(
        chat.finish_turns(TURN_DRAIN_TIMEOUT),
        tokio::time::timeout(RECORDER_TIMEOUT, recorder.finish()),
    );
    if recorder_done.is_err() {
        tracing::warn!("the Discord recorder was still signing out at shutdown");
    }
    if let Some(prepared) = updates.take_prepared() {
        if result.is_ok() && matches!(cause.await, Ok(true)) {
            return Ok(match update::apply::finish(prepared, &db, &stop_asked).await {
                update::apply::Ending::Restart(restart) => Served::Restart(restart),
                update::apply::Ending::Stop => {
                    tracing::info!("shutting down");
                    Served::Stopped
                }
            });
        }
        prepared.abandon().await;
    }
    if tokio::time::timeout(DB_CLOSE_TIMEOUT, db.close()).await.is_err() {
        // A request the drain stopped waiting for still holds a connection: it ends with the process.
        tracing::warn!("database connections were still in use at shutdown");
    }
    result.map(|_| Served::Stopped).map_err(CommandError::Serve)
}

/// Tidies `DATA_DIR/updates` ([`trial::reconcile`]). A failure only gets a warning: the server
/// runs either way, and the next start tries again.
fn reconcile_updates(data_dir: &std::path::Path) {
    let layout = Layout::new(data_dir);
    let done = match trial::reconcile(&layout, &trial::Context::this(&layout, now_ms())) {
        Ok(done) => done,
        Err(err) => {
            tracing::warn!(error = %err, "could not tidy the installed updates");
            return;
        }
    };
    if let Some(rolled_back) = done.rolled_back {
        tracing::warn!(
            version = %rolled_back.version,
            reason = ?rolled_back.reason,
            "the update was rolled back to the version before it"
        );
    }
    if let Some(dropped) = done.dropped {
        let version = dropped.version;
        match dropped.why {
            trial::DropReason::Replaced => tracing::info!(
                %version,
                "no longer starting the installed update, which this version replaces"
            ),
            trial::DropReason::Unverified(problem) => tracing::warn!(
                %version,
                %problem,
                "no longer starting the installed update, which doesn't verify; this version runs instead"
            ),
        }
    }
    if let Some(job) = done.job {
        match job.kind {
            crate::update::status::ResultKind::Updated => tracing::info!(
                version = %job.to,
                "the update installed before the last stop is done"
            ),
            _ => tracing::warn!(
                version = %job.to,
                "the server stopped while it installed the update; it was not installed"
            ),
        }
    }
    if let Some((version, problem)) = done.unread {
        tracing::warn!(%version, %problem, "the installed update couldn't be read; the next start tries it again");
    }
    if let Some((version, problem)) = done.kept {
        tracing::warn!(%version, %problem, "this image can't start the installed update; it is kept for an image that can");
    }
    for name in done.removed {
        tracing::info!(name = %name.to_string_lossy(), "removed from the installed updates");
    }
    for problem in done.problems {
        tracing::warn!(%problem, "could not tidy the installed updates");
    }
}

/// A command's open database, with its hold on `DATA_DIR/.cli.lock` (shared), kept until the
/// database is closed, so no rollback replaces the database underneath the command
/// ([`command_lock`]).
pub struct CommandDb {
    db: Db,
    _lock: command_lock::Shared,
}

impl CommandDb {
    /// Closes the database, then lets go of the lock.
    pub async fn close(self) {
        self.db.close().await;
    }
}

impl std::ops::Deref for CommandDb {
    type Target = Db;

    fn deref(&self) -> &Db {
        &self.db
    }
}

/// Opens the database for a command. It first takes `.cli.lock` shared, and once it holds it
/// refuses while an update is on trial or being rolled back: the launcher refused commands that
/// started during a trial, and this catches one that started before (at a password prompt, say).
pub async fn open_for_command(config: &Config) -> Result<CommandDb, CommandError> {
    let lock = command_lock::hold_shared(&config.data_dir)
        .await
        .map_err(|err| match err {
            CommandLockError::Held => CommandError::Input(UPDATE_IN_PROGRESS.to_owned()),
            err => CommandError::Input(err.to_string()),
        })?;
    let launched = is_launched(std::env::var_os(ENV_LAUNCHED).as_deref());
    trial::ensure_no_trial(&Layout::new(&config.data_dir), None, launched).map_err(|err| match err {
        TrialError::Pending(_) | TrialError::SnapshotWithoutState => {
            CommandError::Input(UPDATE_IN_PROGRESS.to_owned())
        }
        err => CommandError::Trial(err),
    })?;
    let db = Db::open(&config.database_path()).await?;
    Ok(CommandDb { db, _lock: lock })
}

/// Warns when the file system of `DATA_DIR` couldn't take the serve lock.
fn warn_if_unlocked(lock: &Acquired, config: &Config) {
    if let Acquired::Unsupported(err) = lock {
        tracing::warn!(
            path = %serve_lock::path(&config.data_dir).display(),
            error = %err,
            "the file system of DATA_DIR can't lock files, so nothing stops a second server \
             from using the same data directory at the same time"
        );
    }
}

/// How long requests in flight get to finish once the server stops. Requests still running then
/// are no longer waited for.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a shutdown waits for chat turns to store their interrupted answers.
const TURN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a shutdown waits for the Discord recorder's bot to sign out, after the drain.
const RECORDER_TIMEOUT: Duration = Duration::from_secs(5);

/// How long closing the database waits for connections still in use after the drain.
const DB_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// How [`serve_until`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drain {
    /// Every request in flight finished.
    Finished,
    /// Requests were still running when the drain time was up, and are no longer waited for.
    TimedOut,
}

/// Serves `app` on `listener` until `stop` completes. Then it accepts no new connections, gives the
/// requests in flight `drain` to finish, and stops waiting for them.
pub async fn serve_until(
    listener: TcpListener,
    app: Router,
    stop: impl Future<Output = ()>,
    drain: Duration,
) -> std::io::Result<Drain> {
    let stopping = CancellationToken::new();
    let mut server = tokio::spawn(
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .with_graceful_shutdown(stopping.clone().cancelled_owned())
            .into_future(),
    );
    tokio::select! {
        // axum doesn't stop on its own; should its task end anyway, say how.
        joined = &mut server => return server_result(joined).map(|()| Drain::Finished),
        () = stop => {}
    }
    stopping.cancel();
    match tokio::time::timeout(drain, &mut server).await {
        Ok(joined) => server_result(joined).map(|()| Drain::Finished),
        Err(_) => {
            server.abort();
            tracing::warn!(
                seconds = drain.as_secs_f64(),
                "requests were still running when the drain time was up; no longer waiting for them"
            );
            Ok(Drain::TimedOut)
        }
    }
}

fn server_result(joined: Result<std::io::Result<()>, tokio::task::JoinError>) -> std::io::Result<()> {
    match joined {
        Ok(result) => result,
        Err(err) => match err.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            Err(err) => Err(std::io::Error::other(err)),
        },
    }
}

/// OAuth housekeeping (ADR-151): grants past their refresh horizon, old codes, clients nobody ever
/// got a token for in 30 days, and clients without a grant that nobody used in 90 days.
pub async fn purge_oauth(conn: &mut sqlx::SqliteConnection, now: i64) {
    use crate::repo::oauth;
    let day = crate::clock::DAY_MS;
    match api_tokens::delete_expired_grants(conn, now).await {
        Ok(removed) if removed > 0 => tracing::debug!(removed, "expired OAuth grants removed"),
        Ok(_) => {}
        Err(err) => tracing::warn!(error = %err, "could not remove expired OAuth grants"),
    }
    match oauth::delete_codes_expired_before(conn, now - crate::services::oauth::CODE_RETAIN_MS).await {
        Ok(removed) if removed > 0 => tracing::debug!(removed, "old OAuth codes removed"),
        Ok(_) => {}
        Err(err) => tracing::warn!(error = %err, "could not remove old OAuth codes"),
    }
    match oauth::delete_unused_clients_before(conn, now - 30 * day).await {
        Ok(removed) if removed > 0 => tracing::debug!(removed, "unused OAuth clients removed"),
        Ok(_) => {}
        Err(err) => tracing::warn!(error = %err, "could not remove unused OAuth clients"),
    }
    match oauth::delete_idle_clients_before(conn, now - 90 * day).await {
        Ok(removed) if removed > 0 => tracing::debug!(removed, "idle OAuth clients removed"),
        Ok(_) => {}
        Err(err) => tracing::warn!(error = %err, "could not remove idle OAuth clients"),
    }
}

/// The credential rate limits. Builds with the `dev-tools` feature (dev and end-to-end tests, never
/// the release image) can relax them with `LOREFORGE_DEV_RELAXED_RATE_LIMITS=1`, because every
/// browser in an e2e run shares one address.
fn rate_limits() -> RateLimitConfig {
    #[cfg(feature = "dev-tools")]
    if std::env::var_os("LOREFORGE_DEV_RELAXED_RATE_LIMITS").is_some_and(|value| value == "1") {
        tracing::warn!("credential rate limits are relaxed (LOREFORGE_DEV_RELAXED_RATE_LIMITS=1)");
        return RateLimitConfig::relaxed();
    }
    RateLimitConfig::default()
}

/// Periodic work: idle rate-limit keys every minute; expired sessions and trashed pages older than
/// 30 days every hour; with `UPDATE_CHECK=daily`, the daily check for updates when it is due
/// ([`crate::update::Updates::daily_tick`]; with any other setting it never connects).
fn spawn_housekeeping(state: AppState) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        let mut ticks: u64 = 0;
        // The daily check runs on a task of its own, one at a time: its requests to GitHub may
        // take a minute, and the rest of the housekeeping doesn't wait for them.
        let checking = Arc::new(AtomicBool::new(false));
        loop {
            tokio::select! {
                () = state.shutdown.cancelled() => break,
                _ = ticker.tick() => {}
            }
            state.limits.housekeeping();
            ticks += 1;
            if ticks % 60 == 1
                && let Ok(mut conn) = state.db.writer.acquire().await
            {
                match sessions::delete_expired(&mut conn, now_ms()).await {
                    Ok(removed) if removed > 0 => tracing::debug!(removed, "expired sessions removed"),
                    Ok(_) => {}
                    Err(err) => tracing::warn!(error = %err, "could not remove expired sessions"),
                }
            }
            if ticks % 60 == 1
                && let Ok(mut conn) = state.db.writer.acquire().await
            {
                // Expired agent tokens stay listed (as expired) for 30 days, then go.
                let now = state.clock.now_ms();
                let cutoff = now - 30 * crate::clock::DAY_MS;
                match crate::repo::api_tokens::delete_expired_before(&mut conn, cutoff).await {
                    Ok(removed) if removed > 0 => tracing::debug!(removed, "expired agent tokens removed"),
                    Ok(_) => {}
                    Err(err) => tracing::warn!(error = %err, "could not remove expired agent tokens"),
                }
                purge_oauth(&mut conn, now).await;
            }
            if ticks % 60 == 1 {
                match crate::services::content::purge_expired_trash(&state.db, now_ms()).await {
                    Ok(purged) if purged > 0 => tracing::info!(purged, "expired pages purged from the trash"),
                    Ok(_) => {}
                    Err(err) => tracing::warn!(code = err.code(), "could not purge the trash"),
                }
            }
            if !checking.swap(true, Ordering::AcqRel) {
                let (updates, shutdown, checking) =
                    (state.updates.clone(), state.shutdown.clone(), checking.clone());
                tokio::spawn(async move {
                    tokio::select! {
                        () = shutdown.cancelled() => {}
                        () = updates.daily_tick(now_ms()) => {}
                    }
                    checking.store(false, Ordering::Release);
                });
            }
        }
    });
}

/// `loreforge create-user`: creates an account directly (e.g. the first DM on a headless server).
pub async fn create_user(config: Config, args: CreateUserArgs) -> Result<(), CommandError> {
    // Validate the names before asking for a password.
    Username::parse(&args.username)?;
    let password = read_password(args.password_stdin)?;
    let db = open_for_command(&config).await?;
    let result = create_account(&db, &args, password).await;
    db.close().await;
    println!("{}", result?);
    Ok(())
}

/// The work of `create-user`, on an open database. Returns the confirmation to print.
pub async fn create_account(
    db: &Db,
    args: &CreateUserArgs,
    password: String,
) -> Result<String, CommandError> {
    let username = Username::parse(&args.username)?;
    let display_name = DisplayName::parse(args.display_name.as_deref().unwrap_or(&args.username))?;
    let role = match args.role {
        RoleArg::Dm => Role::Dm,
        RoleArg::Player => Role::Player,
    };
    validate_password(&password)?;
    let password_hash = Passwords::new().hash(password).await?;

    let mut tx = db.write().await?;
    if role == Role::Player && users::count(&mut *tx).await? == 0 {
        // A player as the only account would leave nobody able to manage the instance, and the
        // setup link stops working once any account exists.
        return Err(CommandError::Input(
            "The first account must be a DM. Run the command again with --role dm.".to_owned(),
        ));
    }
    let user = insert_account(
        &mut tx,
        &NewAccount {
            username,
            display_name,
            role,
            password_hash,
        },
    )
    .await?;
    if role != Role::Dm {
        tx.commit().await?;
        return Ok(format!(
            "Created the {} account \"{}\".",
            role.as_str(),
            user.username
        ));
    }
    // A DM gets a recovery key, as at first-run setup (ADR-157).
    let key = RecoveryKey::generate();
    recovery_keys::replace(&mut tx, user.id, &key.hash(), now_ms()).await?;
    tx.commit().await?;
    Ok(format!(
        "Created the {} account \"{}\".\n\
         Recovery key (shown only now; save it somewhere safe, e.g. a password manager):\n{}\n\
         With it, \"{}\" can set a new password from the sign-in page (\"Forgot your password?\").",
        role.as_str(),
        user.username,
        key.display(),
        user.username
    ))
}

/// `loreforge reset-password`: prints a one-time reset link, or sets the password from stdin.
pub async fn reset_password(config: Config, args: ResetPasswordArgs) -> Result<(), CommandError> {
    let username = Username::parse(&args.username)?;
    let password = if args.password_stdin {
        Some(read_password(true)?)
    } else {
        None
    };
    let db = open_for_command(&config).await?;
    let result = reset_account_password(&db, &config, &username, password).await;
    db.close().await;
    println!("{}", result?);
    Ok(())
}

/// The work of `reset-password`, on an open database: sets `new_password` directly, or creates a
/// one-time reset link when it is `None`. Returns the text to print.
pub async fn reset_account_password(
    db: &Db,
    config: &Config,
    username: &Username,
    new_password: Option<String>,
) -> Result<String, CommandError> {
    let user = users::find_by_username(&db.reader, username.as_str())
        .await?
        .ok_or_else(|| {
            CommandError::Input(format!("There is no account named \"{}\".", username.as_str()))
        })?;
    let now = now_ms();

    if let Some(password) = new_password {
        validate_password(&password)?;
        let password_hash = Passwords::new().hash(password).await?;
        let mut tx = db.write().await?;
        users::set_password(&mut tx, user.id, &password_hash, now).await?;
        resets::invalidate_for_user(&mut tx, user.id, now).await?;
        sessions::delete_for_user(&mut tx, user.id).await?;
        api_tokens::delete_for_user(&mut tx, user.id).await?;
        // Whoever had the account before may have made a recovery key (ADR-157).
        let had_key = recovery_keys::delete_for_user(&mut tx, user.id).await?;
        tx.commit().await?;
        let mut done = format!(
            "Password changed for \"{}\"; all of their sessions have ended.",
            user.username
        );
        if had_key {
            done.push_str(
                "\nTheir recovery key no longer works; they can make a new one under Account, Recovery key.",
            );
        }
        return Ok(done);
    }

    if !user.active {
        // Reset links only work for active accounts (the web API refuses the same case).
        return Err(CommandError::Input(format!(
            "The account \"{}\" is deactivated. Reactivate it first, then create a reset link.",
            user.username
        )));
    }
    let token = Token::generate();
    let mut tx = db.write().await?;
    resets::invalidate_for_user(&mut tx, user.id, now).await?;
    resets::insert(&mut tx, &token.hash(), user.id, None, now, now + DAY_MS).await?;
    tx.commit().await?;
    Ok(format!(
        "One-time reset link for \"{}\" (valid for 24 hours):\n{}/reset-password#token={}",
        user.username,
        config.public_origin,
        token.raw()
    ))
}

/// A password read as one line of stdin: without its line ending, and without the byte-order mark
/// Windows PowerShell puts in front of text piped to a program.
fn stdin_password(line: &str) -> String {
    line.strip_prefix('\u{feff}')
        .unwrap_or(line)
        .trim_end_matches(['\r', '\n'])
        .to_owned()
}

/// Reads a password from the first line of stdin, or prompts twice without echo.
pub(crate) fn read_password(from_stdin: bool) -> Result<String, CommandError> {
    if from_stdin {
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|err| CommandError::Input(format!("could not read the password from stdin: {err}")))?;
        return Ok(stdin_password(&line));
    }
    let first = rpassword::prompt_password("New password: ")
        .map_err(|err| CommandError::Input(format!("could not read the password: {err}")))?;
    let second = rpassword::prompt_password("Repeat the password: ")
        .map_err(|err| CommandError::Input(format!("could not read the password: {err}")))?;
    if first != second {
        return Err(CommandError::Input("The passwords do not match.".to_owned()));
    }
    Ok(first)
}

/// `loreforge migrate`: opening the database applies every pending migration.
pub async fn migrate(config: Config) -> Result<(), CommandError> {
    let db = open_for_command(&config).await?;
    db.close().await;
    tracing::info!(path = %config.database_path().display(), "database is up to date");
    Ok(())
}

/// `loreforge reindex`: rebuilds every viewer's search index and page state from their projections
/// (SPEC §7). Safe while the server runs: each step is a short write transaction, and search only
/// misses pages until their step is done.
pub async fn reindex(config: Config) -> Result<(), CommandError> {
    let db = open_for_command(&config).await?;
    let pages = crate::services::derive::reindex(&db, now_ms).await?;
    db.close().await;
    println!("Reindexed {pages} page(s) for every viewer.");
    Ok(())
}

/// `loreforge backup`: writes a backup archive to a new file in DATA_DIR/backups, to `--output`,
/// or to stdout (`--output -`). Safe while the server runs (ADR-128).
pub async fn backup(config: Config, args: BackupArgs) -> Result<(), CommandError> {
    let db = open_for_command(&config).await?;
    let result = write_backup(&db, &config, args.output).await;
    db.close().await;
    eprintln!("{}", result?);
    Ok(())
}

async fn write_backup(
    db: &Db,
    config: &Config,
    output: Option<std::path::PathBuf>,
) -> Result<String, CommandError> {
    let data_dir = &config.data_dir;
    let failed = |err: BackupError| match err {
        BackupError::Save { path, source } => CommandError::Input(format!(
            "Could not save the backup as {}: {source}",
            path.display()
        )),
        err => CommandError::Input(format!("The backup failed: {err}")),
    };
    if output.as_deref() == Some(std::path::Path::new("-")) {
        let file = tempfile::tempfile_in(data_dir)?;
        let (mut file, manifest) = backup::create(db, data_dir, file).await.map_err(failed)?;
        let mut stdout = std::io::stdout().lock();
        std::io::copy(&mut file, &mut stdout)?;
        std::io::Write::flush(&mut stdout)?;
        return Ok(format!(
            "Backup written to standard output ({}).",
            backup::file_name(&manifest)
        ));
    }
    let target = match output {
        Some(path) => {
            let Some(name) = output_file_name(&path).map(ToOwned::to_owned) else {
                return Err(CommandError::Input(format!(
                    "Could not save the backup as {}: --output must end in a file name.",
                    path.display()
                )));
            };
            let dir = match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent.to_owned(),
                _ => std::path::PathBuf::from("."),
            };
            backup::write_new_file(db, data_dir, &dir, |_| name)
                .await
                .map_err(|err| match err {
                    // Named as written, not as `./name`.
                    BackupError::Save { source, .. } => failed(BackupError::Save {
                        path: path.clone(),
                        source,
                    }),
                    err => failed(err),
                })?;
            path
        }
        None => backup::write_new_file(
            db,
            data_dir,
            &data_dir.join(backup::BACKUPS_DIR),
            backup::file_name,
        )
        .await
        .map_err(failed)?,
    };
    Ok(format!("Backup written to {}", target.display()))
}

/// The file `--output` names: its last component, when that is a file name as written, not `.`,
/// `..` or a directory with a trailing separator (which `Path::file_name` would look past).
fn output_file_name(path: &std::path::Path) -> Option<&std::ffi::OsStr> {
    let written = path.as_os_str().to_string_lossy();
    let last = written
        .rsplit(|c| std::path::is_separator(c) || (cfg!(windows) && c == ':'))
        .next()
        .unwrap_or_default();
    path.file_name().filter(|name| name.to_string_lossy() == last)
}

/// `loreforge preflight --database <path>`: migrates and reads that database file, and prints the
/// result as one JSON line on stdout ([`crate::update::preflight`]). Fails when the result isn't
/// `ok`.
pub async fn preflight(args: PreflightArgs) -> Result<(), CommandError> {
    let report = crate::update::preflight::run(&args.database).await;
    let line = serde_json::to_string(&report)
        .map_err(|err| CommandError::Input(format!("could not write the preflight's result: {err}")))?;
    println!("{line}");
    match report.error {
        None if report.ok => Ok(()),
        error => Err(CommandError::Input(format!(
            "The preflight failed: {}",
            error.unwrap_or_default()
        ))),
    }
}

/// `loreforge restore <archive>`: unpacks a backup into an empty DATA_DIR (ADR-128).
///
/// It holds the serve lock ([`serve_lock`]) throughout: a server must not start on the data
/// directory while it is being filled, and refuses to.
pub async fn restore(config: Config, args: RestoreArgs) -> Result<(), CommandError> {
    let lock = serve_lock::acquire(&config.data_dir)?;
    warn_if_unlocked(&lock, &config);
    let manifest = backup::restore(&args.archive, &config.data_dir)
        .await
        .map_err(|err| CommandError::Input(format!("The restore failed: {err}")))?;
    let made = crate::clock::datetime(manifest.created_at)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();
    println!(
        "Restored the backup made {made} by version {} into {}. Start the server as usual; everyone signs in again. Invite and password reset links from before the backup no longer work, so create new ones if you need them.",
        manifest.version,
        config.data_dir.display()
    );
    Ok(())
}

/// `loreforge healthcheck`: a dependency-free HTTP probe of `/api/v1/health` on the local server
/// listening on `bind_addr` (`BIND_ADDR`, see `config::bind_addr_from_env`).
pub async fn healthcheck(bind_addr: SocketAddr) -> bool {
    let target = local_target(bind_addr);
    let probe = async {
        let mut stream = TcpStream::connect(target).await.ok()?;
        let request = format!(
            "GET /api/v1/health HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut head = [0_u8; 16];
        stream.read_exact(&mut head).await.ok()?;
        Some(head.starts_with(b"HTTP/1.1 200") || head.starts_with(b"HTTP/1.0 200"))
    };
    matches!(
        tokio::time::timeout(Duration::from_secs(3), probe).await,
        Ok(Some(true))
    )
}

/// Maps a wildcard bind address to the matching loopback address.
pub(crate) fn local_target(bind: SocketAddr) -> SocketAddr {
    match bind {
        SocketAddr::V4(addr) if addr.ip().is_unspecified() => {
            SocketAddr::from((Ipv4Addr::LOCALHOST, addr.port()))
        }
        SocketAddr::V6(addr) if addr.ip().is_unspecified() => {
            SocketAddr::from((Ipv6Addr::LOCALHOST, addr.port()))
        }
        other => other,
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_piped_password_loses_its_line_ending_and_a_byte_order_mark() {
        assert_eq!(stdin_password("\u{feff}secret pass\r\n"), "secret pass");
        assert_eq!(stdin_password("secret pass\n"), "secret pass");
        assert_eq!(stdin_password("  spaced  \n"), "  spaced  ");
    }

    #[test]
    fn a_backup_goes_only_to_a_file_the_output_names() {
        use std::path::Path;
        for (output, name) in [
            ("nightly.tar", "nightly.tar"),
            ("out/nightly.tar", "nightly.tar"),
            ("/srv/backups/nightly.tar", "nightly.tar"),
            ("../nightly.tar", "nightly.tar"),
            (".hidden.tar", ".hidden.tar"),
        ] {
            assert_eq!(
                output_file_name(Path::new(output)),
                Some(std::ffi::OsStr::new(name)),
                "{output}"
            );
        }
        for output in ["", ".", "..", "/", "out/", "out/.", "out/..", "/srv/backups/"] {
            assert_eq!(output_file_name(Path::new(output)), None, "{output:?}");
        }
        #[cfg(windows)]
        {
            assert_eq!(
                output_file_name(Path::new(r"C:\backups\nightly.tar")),
                Some(std::ffi::OsStr::new("nightly.tar"))
            );
            assert_eq!(
                output_file_name(Path::new("C:nightly.tar")),
                Some(std::ffi::OsStr::new("nightly.tar"))
            );
            assert_eq!(output_file_name(Path::new(r"C:\backups\")), None);
        }
    }

    #[test]
    fn wildcard_bind_addresses_map_to_loopback() {
        let v4: SocketAddr = "0.0.0.0:8080".parse().expect("valid");
        let v6: SocketAddr = "[::]:9000".parse().expect("valid");
        let specific: SocketAddr = "192.168.1.5:8080".parse().expect("valid");
        assert_eq!(local_target(v4), "127.0.0.1:8080".parse().expect("valid"));
        assert_eq!(local_target(v6), "[::1]:9000".parse().expect("valid"));
        assert_eq!(local_target(specific), specific);
    }
}
