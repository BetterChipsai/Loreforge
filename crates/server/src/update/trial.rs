//! A new version's first start, and the tidying every server start does (ADR-141).
//!
//! **A trial** is `serve` started by the launcher with `LOREFORGE_TRIAL=<version>`:
//! 1. [`Trial::begin`] reads the trial from `launch.json` and starts a [`Watchdog`] that ends the
//!    process with [`EXIT_UNCONFIRMED`] once `deadlineSecs` (clamped to 300–7200 s) have passed
//!    without a confirmation: a trial that hangs is a trial that failed, and the launcher counts
//!    its attempts.
//! 2. The server opens (and migrates) the database, binds its port and builds its router, then
//!    [`self_check`]s through that router before it accepts a single connection.
//! 3. [`Trial::confirm`] writes `{active: T, trial: null}` first, which is the moment the update
//!    counts as done, and records that result in `status.json` right away; only then does it
//!    remove the database snapshot and every other installed version, and prune pre-update
//!    backups to the newest of each of the last two versions they were made from.
//!
//! Anything failing before the confirmation ends the process with an error, and the launcher
//! starts the trial again or rolls it back. A trial whose rollback the launcher has begun (its
//! record is in `launch.json`) is no longer one: only the launcher goes on from there.
//!
//! **[`ensure_no_trial`]** runs at every server start before the database is opened, and in every
//! command that opens it: no process other than the trial itself may use a database that a pending
//! trial's rollback would replace, so a server not started as that trial (one run with
//! `LOREFORGE_LAUNCHED` by hand, or a build that has no launcher) refuses to start.
//!
//! **[`reconcile`]** runs at every server start, after the database opened: it shows a rollback to
//! DMs (in `status.json`) and clears it from `launch.json`; an image binary drops an active release
//! it doesn't need or whose own files are known not to verify (one that couldn't be read just now
//! stays, and so does one only this image can't start: the other variant's, say); and
//! it removes installed versions nothing refers to, stale snapshots and the updater's dot-leftovers.
//! It never removes the running version, the active one, or a pending trial and the version it
//! started from.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;

use super::keys::TrustRoots;
use super::launch_state::{self, LaunchState, RolledBack, Stored};
use super::launcher::{ENV_LAUNCHED, ENV_TRIAL, is_launched};
use super::layout::{self, DirProblem, Entry, Layout, ReleaseVersion};
use super::manifest::Host;
use super::status::{self, LastResult, ResultKind};
use crate::{backup, spa};

/// The exit code of a trial whose watchdog ran out (`EX_TEMPFAIL`).
pub const EXIT_UNCONFIRMED: i32 = 75;
/// The shortest and longest time a trial gets to confirm, whatever `deadlineSecs` says.
pub const MIN_DEADLINE: Duration = Duration::from_secs(300);
pub const MAX_DEADLINE: Duration = Duration::from_secs(7200);
/// How many versions keep their newest pre-update backup ([`backup::prune_pre_update`]): after the
/// install's backup, and once an update is confirmed.
pub const KEEP_PRE_UPDATE_BACKUPS: usize = 2;
/// How long one request of the self-check may take.
const SELF_CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// The most of a self-check response read.
const SELF_CHECK_BODY_LIMIT: usize = 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum TrialError {
    #[error("{ENV_TRIAL} is not a release version like 1.2.3")]
    Version,
    #[error("{ENV_TRIAL} names the update {0}, but launch.json has no trial of it pending")]
    NotPending(ReleaseVersion),
    #[error("this binary reports version {reported}, not the version {trial} it was installed as")]
    OtherVersion { reported: String, trial: ReleaseVersion },
    #[error("launch.json can't be read: {0}")]
    Read(#[source] io::Error),
    #[error("the self-check failed: {0}")]
    SelfCheck(String),
    #[error("could not confirm the update: {0}")]
    Confirm(#[source] io::Error),
    #[error(
        "the update is confirmed, but its database snapshot couldn't be removed ({0}); the next start \
         removes it before anything serves"
    )]
    Snapshot(#[source] io::Error),
    #[error(
        "the update {0} is on trial or being rolled back in this data directory, and this process \
         is not that trial (or the trial's rollback has begun): start the server through the \
         image's binary (without LOREFORGE_LAUNCHED), whose launcher finishes the trial or rolls \
         it back"
    )]
    Pending(ReleaseVersion),
    #[error(
        "DATA_DIR/updates holds a database snapshot, but launch.json is missing or can't be read: \
         start the server through the image's binary, whose launcher rebuilds it and rolls the \
         update back"
    )]
    SnapshotWithoutState,
    #[error(
        "DATA_DIR/updates/launch.json was written by a newer launcher (format {0}): pull the current image"
    )]
    NewerState(u64),
}

/// The trial this server runs as, from the moment its watchdog started until it confirms.
#[derive(Debug)]
pub struct Trial {
    version: ReleaseVersion,
    from: Option<ReleaseVersion>,
    watchdog: Watchdog,
}

impl Trial {
    /// The trial this `serve` runs as: `LOREFORGE_TRIAL`, when a launcher started this process.
    /// Starts its watchdog, which ends the process with [`EXIT_UNCONFIRMED`]. `None` when this is
    /// no trial.
    pub fn begin(data_dir: &Path) -> Result<Option<Self>, TrialError> {
        let launched = is_launched(std::env::var_os(ENV_LAUNCHED).as_deref());
        let trial = std::env::var_os(ENV_TRIAL);
        Self::begin_with(
            data_dir,
            launched,
            trial.as_deref(),
            MIN_DEADLINE,
            |version, deadline| {
                // Logging may be what hangs: say it on stderr directly, and exit even if that fails.
                let _ = writeln!(
                    io::stderr(),
                    "the update {version} on trial did not confirm within {} seconds; stopping",
                    deadline.as_secs()
                );
                std::process::exit(EXIT_UNCONFIRMED);
            },
        )
    }

    /// [`Trial::begin`] with `LOREFORGE_LAUNCHED` and `LOREFORGE_TRIAL` given, the shortest
    /// deadline `shortest`, and what the watchdog does once the deadline passed without a
    /// confirmation.
    pub(crate) fn begin_with(
        data_dir: &Path,
        launched: bool,
        trial: Option<&OsStr>,
        shortest: Duration,
        expire: impl FnOnce(&ReleaseVersion, Duration) + Send + 'static,
    ) -> Result<Option<Self>, TrialError> {
        let Some(raw) = trial else {
            return Ok(None);
        };
        if !launched {
            tracing::warn!("{ENV_TRIAL} is set, but no launcher started this server; ignoring it");
            return Ok(None);
        }
        let version = trial_version(raw)?;
        let stored = launch_state::read(&Layout::new(data_dir)).map_err(TrialError::Read)?;
        let pending = pending(&stored, &version)?;
        let deadline = clamped_deadline(pending.deadline_secs, shortest);
        // The watchdog first: a log that blocks (a stdout nobody reads) must not hold the trial
        // up before anything can end it.
        let watchdog = {
            let version = version.clone();
            Watchdog::start(deadline, move || expire(&version, deadline))
        };
        tracing::info!(
            version = %version,
            attempt = pending.attempts,
            deadline_secs = deadline.as_secs(),
            "starting the update on trial; it must confirm before the deadline"
        );
        Ok(Some(Self {
            version: pending.version.clone(),
            from: pending.from.clone(),
            watchdog,
        }))
    }

    pub fn version(&self) -> &ReleaseVersion {
        &self.version
    }

    /// Checks that this binary is the version on trial and that `app` serves ([`self_check`]).
    pub async fn check(&self, app: &Router) -> Result<(), TrialError> {
        let reported = crate::version::current();
        if reported != self.version.to_string() {
            return Err(TrialError::OtherVersion {
                reported: reported.to_owned(),
                trial: self.version.clone(),
            });
        }
        self_check(app.clone(), reported)
            .await
            .map_err(TrialError::SelfCheck)
    }

    /// Confirms the update, as the module documentation describes: `launch.json` first, and the
    /// watchdog stops once it says so; the result is recorded for DMs at once, since nothing
    /// later records it (a start killed in between leaves the update done and unrecorded, and the
    /// install's job must then count as updated, not interrupted). Then the database snapshot goes,
    /// on its own: a snapshot left beside a confirmed release would make a lost `launch.json` look
    /// like a trial to roll back, so failing to remove it ends the start before it serves (the
    /// next start's launcher removes it, or stops). The rest of the clean-up only logs its
    /// failures.
    pub fn confirm(self, data_dir: &Path, now_ms: i64) -> Result<(), TrialError> {
        self.confirm_with(data_dir, now_ms, remove_snapshot)
    }

    /// [`Trial::confirm`], removing the snapshot with `remove_snapshot`.
    pub(crate) fn confirm_with(
        self,
        data_dir: &Path,
        now_ms: i64,
        remove_snapshot: impl FnOnce(&Layout, &ReleaseVersion) -> io::Result<()>,
    ) -> Result<(), TrialError> {
        let Self {
            version,
            from,
            watchdog,
        } = self;
        let layout = Layout::new(data_dir);
        commit(&layout, &version).map_err(TrialError::Confirm)?;
        watchdog.confirm();
        tracing::info!(version = %version, "the update is confirmed");
        record_updated(&layout, &version, from.as_ref(), now_ms);
        remove_snapshot(&layout, &version).map_err(TrialError::Snapshot)?;
        tidy_after_confirm(&layout, &version);
        Ok(())
    }
}

/// Removes `version`'s database snapshot, when its directory is a real one.
fn remove_snapshot(layout: &Layout, version: &ReleaseVersion) -> io::Result<()> {
    let dir = layout.version_dir(version);
    if layout::is_real_dir(&dir)? && remove_any(&layout.snapshot(version))? {
        layout::sync_dir(&dir)?;
    }
    Ok(())
}

/// Refuses while a trial other than `this` is pending in `layout`, or a rollback is under way
/// (see the module documentation). A pending trial only lets its own process through
/// (`this`, from [`Trial::begin`]), and not even that once its rollback has begun; a missing or
/// unreadable `launch.json` beside a snapshot means a trial the launcher hasn't rebuilt yet; a
/// newer format only a process a launcher started may pass, since that launcher read it. Without
/// `updates/` nothing is pending.
pub fn ensure_no_trial(
    layout: &Layout,
    this: Option<&ReleaseVersion>,
    launched: bool,
) -> Result<(), TrialError> {
    if !layout::is_real_dir(&layout.updates()).map_err(TrialError::Read)? {
        return Ok(());
    }
    match &launch_state::read(layout).map_err(TrialError::Read)? {
        Stored::V1(
            state @ LaunchState {
                trial: Some(trial), ..
            },
        ) if Some(&trial.version) != this || state.rollback_under_way().is_some() => {
            Err(TrialError::Pending(trial.version.clone()))
        }
        Stored::V1(_) => Ok(()),
        Stored::NewerFormat(_) if launched => Ok(()),
        Stored::NewerFormat(format) => Err(TrialError::NewerState(*format)),
        Stored::Missing | Stored::Corrupt(_) => {
            let found = layout::scan(layout)
                .map_err(|err| TrialError::Read(io::Error::other(err)))?
                .unwrap_or_default();
            if found.iter().any(|found| found.snapshot.is_present()) {
                Err(TrialError::SnapshotWithoutState)
            } else {
                Ok(())
            }
        }
    }
}

fn trial_version(raw: &OsStr) -> Result<ReleaseVersion, TrialError> {
    raw.to_str()
        .and_then(ReleaseVersion::parse)
        .ok_or(TrialError::Version)
}

/// The trial of `version` that `stored` says is pending. Once the launcher has begun to roll it
/// back ([`LaunchState::rollback_under_way`]), it is [`TrialError::Pending`]: the launcher may
/// already have removed the database's write-ahead log, and only it finishes from there.
pub fn pending<'a>(
    stored: &'a Stored,
    version: &ReleaseVersion,
) -> Result<&'a launch_state::Trial, TrialError> {
    match stored {
        Stored::V1(
            state @ LaunchState {
                trial: Some(trial), ..
            },
        ) if trial.version == *version => {
            if state.rollback_under_way().is_some() {
                Err(TrialError::Pending(version.clone()))
            } else {
                Ok(trial)
            }
        }
        _ => Err(TrialError::NotPending(version.clone())),
    }
}

/// How long a trial with `deadline_secs` gets: clamped to [`MIN_DEADLINE`]–[`MAX_DEADLINE`].
pub fn deadline(deadline_secs: u64) -> Duration {
    clamped_deadline(deadline_secs, MIN_DEADLINE)
}

/// The `deadlineSecs` an install gives a trial whose migration took `migrate` in the preflight:
/// [`MIN_DEADLINE`] plus three times that, at least [`MIN_DEADLINE`]. `None` when that is more
/// than [`MAX_DEADLINE`]: the watchdog would end the trial before its migration could finish,
/// twice, and then roll it back, so the install refuses such an update (the image updates it).
pub fn deadline_for_migration(migrate: Duration) -> Option<u64> {
    let wanted = MIN_DEADLINE.checked_add(migrate.checked_mul(3)?)?;
    // Whole seconds, rounded up.
    (wanted <= MAX_DEADLINE).then(|| wanted.as_secs() + u64::from(wanted.subsec_nanos() > 0))
}

fn clamped_deadline(deadline_secs: u64, shortest: Duration) -> Duration {
    Duration::from_secs(deadline_secs).clamp(shortest.min(MAX_DEADLINE), MAX_DEADLINE)
}

/// Runs `expire` on its own thread once `deadline` has passed, unless [`Watchdog::confirm`] came
/// first. Dropped unconfirmed, it keeps waiting: a process that is still there at the deadline
/// never confirmed.
#[derive(Debug)]
pub struct Watchdog {
    confirmed: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Watchdog {
    pub fn start(deadline: Duration, expire: impl FnOnce() + Send + 'static) -> Self {
        let (confirmed, receiver) = mpsc::channel::<()>();
        let until = Instant::now() + deadline;
        let thread = std::thread::Builder::new()
            .name("trial-watchdog".to_owned())
            .spawn(move || match receiver.recv_timeout(deadline) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => expire(),
                Err(RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(until.saturating_duration_since(Instant::now()));
                    expire();
                }
            })
            // Without its watchdog a trial could hang forever: fail the start instead.
            .expect("the trial's watchdog thread starts");
        Self {
            confirmed,
            thread: Some(thread),
        }
    }

    /// Stops the watchdog: `expire` never runs.
    pub fn confirm(mut self) {
        let _ = self.confirmed.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Checks a server that accepts nothing yet through its router: `GET /api/v1/health` answers 200
/// with `version`, and `GET /` serves an HTML page whose `<meta name="loreforge-version">` names
/// `version` too (the open pages of the version before compare it with what answers them, and ask
/// to reload). Returns what failed.
pub async fn self_check(app: Router, version: &str) -> Result<(), String> {
    let (status, content_type, body) = request(&app, "/api/v1/health").await?;
    if status != StatusCode::OK {
        return Err(format!("/api/v1/health answered {status}"));
    }
    let health: serde_json::Value =
        serde_json::from_slice(&body).map_err(|err| format!("/api/v1/health isn't JSON: {err}"))?;
    if health["version"] != version {
        return Err(format!(
            "/api/v1/health reports version {}, not {version}",
            health["version"]
        ));
    }
    if !content_type.starts_with("application/json") {
        return Err(format!("/api/v1/health answered {content_type}"));
    }
    let (status, content_type, body) = request(&app, "/").await?;
    if status != StatusCode::OK || !content_type.starts_with("text/html") {
        return Err(format!("/ answered {status} {content_type}"));
    }
    let page = String::from_utf8_lossy(&body);
    match spa::version_in_page(&page) {
        Some(named) if named == spa::escape_attribute(version) => Ok(()),
        Some(named) => Err(format!("/ names version {named}, not {version}")),
        None => Err(format!(
            "/ names no version (<meta name=\"{}\">)",
            spa::VERSION_META
        )),
    }
}

async fn request(app: &Router, path: &str) -> Result<(StatusCode, String, Vec<u8>), String> {
    let mut request = Request::get(path)
        .header(header::HOST, "localhost")
        .body(Body::empty())
        .map_err(|err| err.to_string())?;
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 0))));
    let response = tokio::time::timeout(SELF_CHECK_TIMEOUT, app.clone().oneshot(request))
        .await
        .map_err(|_| format!("{path} didn't answer within {SELF_CHECK_TIMEOUT:?}"))?
        .map_err(|err| format!("{path} failed: {err}"))?;
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let body = axum::body::to_bytes(response.into_body(), SELF_CHECK_BODY_LIMIT)
        .await
        .map_err(|err| format!("{path} sent no readable body: {err}"))?;
    Ok((status, content_type, body.to_vec()))
}

/// The update's commit: `launch.json` says `version` is active and no trial is pending, if it
/// still says that trial is pending and no rollback of it has begun.
fn commit(layout: &Layout, version: &ReleaseVersion) -> io::Result<()> {
    let stored = launch_state::read(layout)?;
    let state = match &stored {
        Stored::V1(state)
            if state
                .trial
                .as_ref()
                .is_some_and(|trial| trial.version == *version)
                && state.rollback_under_way().is_none() =>
        {
            state
        }
        _ => {
            return Err(io::Error::other(format!(
                "launch.json no longer has the trial of {version} pending"
            )));
        }
    };
    launch_state::write(
        layout,
        &LaunchState {
            active: Some(version.clone()),
            trial: None,
            rolled_back: state.rolled_back.clone(),
        },
    )
}

/// Records in `status.json` that the update to `version` is done. A failure is only logged: the
/// update is done either way.
fn record_updated(layout: &Layout, version: &ReleaseVersion, from: Option<&ReleaseVersion>, now_ms: i64) {
    let result = LastResult {
        kind: ResultKind::Updated,
        from: from.map(ToString::to_string),
        to: version.to_string(),
        at: now_ms,
        reason: None,
    };
    if let Err(err) = status::record(layout, result) {
        tracing::warn!(error = %err, "could not record the update's result");
    }
}

/// Everything after the snapshot went: the update is done whatever fails here, so failures are
/// only logged, and the next start's [`reconcile`] (or the launcher) removes what is left.
fn tidy_after_confirm(layout: &Layout, version: &ReleaseVersion) {
    let keep = BTreeSet::from([version.clone()]);
    let tidied = tidy(layout, &keep, None);
    for name in tidied.removed {
        tracing::info!(name = %name.to_string_lossy(), "removed from the installed updates");
    }
    for problem in tidied.problems {
        tracing::warn!(%problem, "could not remove the files of the version before the update");
    }
    let backups = layout.data_dir().join(backup::BACKUPS_DIR);
    match backup::prune_pre_update(&backups, KEEP_PRE_UPDATE_BACKUPS, None) {
        Ok(removed) => {
            for path in removed {
                tracing::info!(path = %path.display(), "removed an older pre-update backup");
            }
        }
        Err(err) => tracing::warn!(error = %err, "could not prune the pre-update backups"),
    }
}

/// Who runs [`reconcile`].
#[derive(Debug, Clone)]
pub struct Context {
    /// A launcher started this process: it is an installed release, not the image's binary.
    pub launched: bool,
    /// The installed release this process runs from, if it is one.
    pub running: Option<ReleaseVersion>,
    /// This binary as an image binary: its version and the releases it may start. Only used when
    /// not `launched`.
    pub host: Host,
    pub roots: TrustRoots,
    pub now_ms: i64,
}

impl Context {
    /// This process.
    pub fn this(layout: &Layout, now_ms: i64) -> Self {
        let launched = is_launched(std::env::var_os(ENV_LAUNCHED).as_deref());
        let mut running = running_from(layout, std::env::current_exe().ok().as_deref());
        if running.is_none() && launched {
            running = ReleaseVersion::parse(crate::version::current());
        }
        Self {
            launched,
            running,
            host: Host::this(),
            roots: super::keys::trust_roots(),
            now_ms,
        }
    }
}

/// The installed release `exe` is the binary of: `updates/<version>/loreforge` of `layout`.
pub fn running_from(layout: &Layout, exe: Option<&Path>) -> Option<ReleaseVersion> {
    let dir = exe?.parent()?;
    let version = ReleaseVersion::parse(dir.file_name()?.to_str()?)?;
    let updates = std::fs::canonicalize(layout.updates()).ok()?;
    (std::fs::canonicalize(dir.parent()?).ok()? == updates).then_some(version)
}

/// What [`reconcile`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reconciled {
    /// The rollback it showed to DMs.
    pub rolled_back: Option<RolledBack>,
    /// The active release it dropped, and why.
    pub dropped: Option<Dropped>,
    /// The install a server left pending when it stopped, and how it was recorded: `updated` when
    /// its version is the active release, else `failed` (`interrupted`).
    pub job: Option<LastResult>,
    /// The active release it kept although it couldn't be read just now, and why: the next start's
    /// launcher tries it again.
    pub unread: Option<(ReleaseVersion, DirProblem)>,
    /// The active release it kept although this image can't start it, and why: the problem lies
    /// with the image ([`DirProblem::depends_on_image`]), and another image starts it.
    pub kept: Option<(ReleaseVersion, DirProblem)>,
    /// The names it removed from `updates/`.
    pub removed: Vec<OsString>,
    /// What it couldn't remove, and why: the rest was still tidied.
    pub problems: Vec<String>,
}

/// An active release the image's binary stopped starting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    pub version: ReleaseVersion,
    pub why: DropReason,
}

/// Why the image's binary stopped starting an active release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropReason {
    /// The image is of its version or newer: it replaces the release.
    Replaced,
    /// The release is known not to verify.
    Unverified(DirProblem),
}

/// Tidies `DATA_DIR/updates` at a server start (see the module documentation). Does nothing
/// without `updates/`, and only removes dot-leftovers when `launch.json` is missing, unreadable or
/// of a newer format.
pub fn reconcile(layout: &Layout, ctx: &Context) -> io::Result<Reconciled> {
    let mut done = Reconciled::default();
    if !layout::is_real_dir(&layout.updates())? {
        return Ok(done);
    }
    let mut state = match launch_state::read(layout)? {
        Stored::V1(state) => state,
        Stored::NewerFormat(_) => return Ok(done),
        Stored::Missing | Stored::Corrupt(_) => {
            done.removed = tidy_leftovers(layout)?;
            return Ok(done);
        }
    };
    let mut changed = false;
    // What `status.json` can't take is only a problem: the rest is still tidied, and a rollback
    // stays in `launch.json` for the next start to record.
    let mut recorded = true;
    if let Some(record) = state.rolled_back.clone() {
        let from = record
            .to
            .as_ref()
            .map(ToString::to_string)
            .or_else(|| (!ctx.launched).then(|| ctx.host.current.to_string()));
        let shown = status::record(
            layout,
            LastResult {
                kind: ResultKind::RolledBack,
                from,
                to: record.version.to_string(),
                at: record.at,
                reason: serde_json::to_value(record.reason)
                    .ok()
                    .and_then(|reason| reason.as_str().map(ToOwned::to_owned)),
            },
        );
        match shown {
            Ok(()) => {
                state.rolled_back = None;
                done.rolled_back = Some(record);
                changed = true;
            }
            Err(err) => {
                recorded = false;
                done.problems.push(format!(
                    "the rollback of {} couldn't be recorded, and is kept for the next start: {err}",
                    record.version
                ));
            }
        }
    }
    // Not before the rollback is recorded: that settles the install that led to it.
    if recorded {
        match settle_job(layout, &state, ctx.now_ms) {
            Ok(job) => done.job = job,
            Err(err) => done.problems.push(format!(
                "the install a stopped server left pending couldn't be recorded: {err}"
            )),
        }
    }
    if !ctx.launched
        && state.trial.is_none()
        && let Some(active) = state.active.clone()
    {
        let image = ReleaseVersion::from_version(&ctx.host.current);
        let needed = image.as_ref().is_none_or(|image| active > *image);
        let verdict = if needed {
            layout::verify_installed(layout, &active, &ctx.roots, &ctx.host)
                .map(drop)
                .map_err(DropReason::Unverified)
        } else {
            Err(DropReason::Replaced)
        };
        match verdict {
            Ok(()) => {}
            // Unreadable just now: dropping it would delete a release that may well be fine.
            Err(DropReason::Unverified(problem)) if !problem.is_lasting() => {
                done.unread = Some((active, problem));
            }
            // Fine for another image (the other variant's, a newer one): switching back starts it
            // again, as the launcher's note says, so it stays.
            Err(DropReason::Unverified(problem)) if problem.depends_on_image() => {
                done.kept = Some((active, problem));
            }
            Err(why) => {
                state.active = None;
                done.dropped = Some(Dropped { version: active, why });
                changed = true;
            }
        }
    }
    if changed {
        launch_state::write(layout, &state)?;
    }
    let mut keep: BTreeSet<ReleaseVersion> = state.active.iter().cloned().collect();
    if let Some(trial) = &state.trial {
        keep.insert(trial.version.clone());
        keep.extend(trial.from.iter().cloned());
    }
    keep.extend(ctx.running.iter().cloned());
    let pending = state.trial.as_ref().map(|trial| &trial.version);
    let tidied = tidy(layout, &keep, pending);
    done.removed = tidied.removed;
    done.problems.extend(tidied.problems);
    Ok(done)
}

/// Settles the install `status.json` says is pending, unless its version is the trial `state`
/// has pending (that trial settles it when it confirms, or the launcher when it rolls it back,
/// which the rollback's record then settles): a server stopped during its install. Its version
/// being the active release means the install got through and the trial confirmed, and only the
/// record of that was lost: `updated`. Anything else is `failed` (`interrupted`).
fn settle_job(layout: &Layout, state: &LaunchState, now_ms: i64) -> io::Result<Option<LastResult>> {
    let Some(pending) = status::read(layout).pending else {
        return Ok(None);
    };
    let version = ReleaseVersion::parse(&pending.version);
    if version.is_some() && state.trial.as_ref().map(|trial| &trial.version) == version.as_ref() {
        return Ok(None);
    }
    let updated = version.is_some() && state.active == version;
    let result = LastResult {
        kind: if updated {
            ResultKind::Updated
        } else {
            ResultKind::Failed
        },
        from: pending.from,
        to: pending.version,
        at: now_ms,
        reason: (!updated).then(|| INTERRUPTED.to_owned()),
    };
    status::record(layout, result.clone())?;
    Ok(Some(result))
}

/// The reason of an install that a server's stop cut short.
pub const INTERRUPTED: &str = "interrupted";

/// What [`tidy`] removed, and what it couldn't.
#[derive(Debug, Default)]
struct Tidied {
    removed: Vec<OsString>,
    problems: Vec<String>,
}

/// Removes from `updates/` every installed version not in `keep`, the snapshot of every kept one
/// but `pending`'s, and the dot-leftovers. An entry that can't be removed doesn't stop the others.
fn tidy(layout: &Layout, keep: &BTreeSet<ReleaseVersion>, pending: Option<&ReleaseVersion>) -> Tidied {
    let updates = layout.updates();
    let mut tidied = Tidied::default();
    let entries = match std::fs::read_dir(&updates) {
        Ok(entries) => entries,
        Err(err) => {
            tidied
                .problems
                .push(format!("{} can't be read: {err}", updates.display()));
            return tidied;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                tidied
                    .problems
                    .push(format!("{} can't be read: {err}", updates.display()));
                continue;
            }
        };
        let name = entry.file_name();
        let result = match Entry::classify(&name) {
            Entry::Installed(version) if keep.contains(&version) => {
                if Some(&version) == pending {
                    Ok(None)
                } else {
                    remove_snapshot_of_kept(layout, &version, &entry.path())
                }
            }
            Entry::Installed(_) | Entry::Staging(_) | Entry::Preflight | Entry::Failed(_) | Entry::Temp => {
                remove_any(&entry.path()).map(|removed| removed.then(|| name.clone()))
            }
            Entry::LaunchFile | Entry::StatusFile | Entry::Unknown => Ok(None),
        };
        match result {
            Ok(Some(removed)) => tidied.removed.push(removed),
            Ok(None) => {}
            Err(err) => tidied.problems.push(format!("{}: {err}", name.to_string_lossy())),
        }
    }
    if !tidied.removed.is_empty()
        && let Err(err) = layout::sync_dir(&updates)
    {
        tidied
            .problems
            .push(format!("{} can't be synced: {err}", updates.display()));
    }
    tidied.removed.sort();
    tidied
}

/// Removes the stale snapshot of a version kept at `dir`; the name removed, if there was one.
fn remove_snapshot_of_kept(
    layout: &Layout,
    version: &ReleaseVersion,
    dir: &Path,
) -> io::Result<Option<OsString>> {
    if !layout::is_real_dir(dir)? || !remove_any(&layout.snapshot(version))? {
        return Ok(None);
    }
    layout::sync_dir(dir)?;
    Ok(Some(OsString::from(format!(
        "{version}/{}",
        layout::SNAPSHOT_FILE
    ))))
}

/// Removes only the dot-leftovers.
fn tidy_leftovers(layout: &Layout) -> io::Result<Vec<OsString>> {
    let mut removed = Vec::new();
    for entry in std::fs::read_dir(layout.updates())? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(
            Entry::classify(&name),
            Entry::Staging(_) | Entry::Preflight | Entry::Failed(_) | Entry::Temp
        ) && remove_any(&entry.path())?
        {
            removed.push(name);
        }
    }
    if !removed.is_empty() {
        layout::sync_dir(&layout.updates())?;
    }
    removed.sort();
    Ok(removed)
}

/// Removes whatever `path` is, never following a link: a directory with its contents, or a link or
/// file. False when there was nothing.
pub(crate) fn remove_any(path: &Path) -> io::Result<bool> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    if meta.file_type().is_dir() {
        std::fs::remove_dir_all(path)?;
    } else {
        // Windows removes a link to a directory with `remove_dir`.
        std::fs::remove_file(path).or_else(|err| std::fs::remove_dir(path).map_err(|_| err))?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
