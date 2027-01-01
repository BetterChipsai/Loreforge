//! In-app updates: a DM checks GitHub for a newer release and confirms its install; the binary is
//! downloaded into the data volume, tested on a copy of the database, and started with an automatic
//! rollback (ADR-139 to ADR-142).
//!
//! - [`Updates`]: the server's update service: checks of GitHub, one at a time and at most one a
//!   minute, the daily check, and what DMs see (ADR-139).
//! - [`github`]: asking GitHub for the latest release and reading its signed manifest (ADR-139).
//! - [`space`]: the disk space an update needs.
//! - [`keys`]: the release keys this binary trusts (ADR-140).
//! - [`manifest`]: the signed release manifest (`loreforge_release`), and whether a release can be
//!   installed here (ADR-140).
//! - [`layout`]: `DATA_DIR/updates`, its names, and how an installed release is checked (ADR-141).
//! - [`launch_state`]: `updates/launch.json`, the launcher's frozen state (ADR-141).
//! - [`launcher`]: which binary runs a command, and the file operations that get there (ADR-141).
//! - [`start`]: the launcher at work, first thing in `main`: it decides, then execs (ADR-141).
//! - [`trial`]: a new version's first start (watchdog, self-check, confirm), and the tidying of
//!   `updates/` at every server start (ADR-141).
//! - [`preflight`]: a release's check of a copy of the database before it is started (ADR-141).
//! - [`command_lock`]: `DATA_DIR/.cli.lock`, which keeps commands that have the database open and a
//!   rollback apart (ADR-141).
//! - [`own_release`]: the signed file of the version that runs, for its module list (ADR-163).
//! - [`status`]: `updates/status.json`, what the server remembers for DMs.
//! - [`apply`]: the install job, from a DM's "Install update" to the restart into the new version
//!   (ADR-141).

pub mod apply;
pub mod command_lock;
pub mod github;
pub mod keys;
pub mod launch_state;
pub mod launcher;
pub mod layout;
pub mod manifest;
pub mod own_release;
pub mod preflight;
pub mod space;
pub mod start;
pub mod status;
pub mod trial;

#[cfg(test)]
pub(crate) mod test_support;

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use loreforge_domain::admin::{
    StorageView, UpdateAvailableView, UpdateBlocker, UpdateCheckMode, UpdateCheckOutcome,
    UpdateInstallReason, UpdateInstallView, UpdateJobView, UpdateLastCheckView, UpdateResultKind,
    UpdateResultView, UpdateStatusView, UpdateVariant,
};
use semver::Version;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use self::apply::{JobLimits, Prepared};
use self::github::{CheckError, Checked, Found, ReleaseSource, Remember, SignedRelease};
use self::layout::Layout;
use self::manifest::{Blocked, Host, Manifest};
use self::status::{Available, CheckOutcome, LastCheck, ResultKind, Status};
use crate::clock::{DAY_MS, SECOND_MS, now_ms};
use crate::config::Config;
use crate::version;

const MINUTE_MS: i64 = 60 * SECOND_MS;

/// A real request to GitHub at most this often: a check sooner gets the last one's result.
pub const MIN_CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// The daily check comes this long after the last one, plus up to [`DAILY_JITTER_MS`].
pub const DAILY_INTERVAL_MS: i64 = DAY_MS;
/// The most the daily check is put off at random, so installs don't all ask at the same minute.
pub const DAILY_JITTER_MS: i64 = 60 * MINUTE_MS;
/// The first daily check after it is turned on waits at least this long after the server starts.
pub const FIRST_DAILY_DELAY_MS: i64 = 10 * MINUTE_MS;
/// How long a measure of what `DATA_DIR` holds is used for the space an install needs: walking
/// `assets/` and `maps/` stats every map tile, and DMs' pages poll the status during an install.
pub const STORAGE_FRESH: Duration = Duration::from_secs(60);

/// Why a check of GitHub gave nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CheckFailed {
    /// `UPDATE_CHECK=off`: no check is made.
    #[error("update checks are off (UPDATE_CHECK=off)")]
    Off,
    #[error(transparent)]
    Check(#[from] CheckError),
}

/// The update service in [`crate::app::AppState`] (ADR-139).
///
/// - **Checks** ([`Updates::check`]) go to the [`ReleaseSource`]: GitHub, unless a test (or
///   `LOREFORGE_DEV_UPDATE_SOURCE` in a `dev-tools` build) put another in its place. Checks that
///   come together share one request, and GitHub is asked at most once every
///   [`MIN_CHECK_INTERVAL`]: a check sooner gets the last result again. After a rate limit nothing
///   is asked until the wait GitHub named is over. With `UPDATE_CHECK=off` nothing ever connects.
/// - **What a check found** is kept in `updates/status.json` ([`status`]), so it survives a
///   restart: when, its outcome, the newer release it verified, and GitHub's `ETag`.
/// - **The daily check** ([`Updates::daily_tick`], with `UPDATE_CHECK=daily`) runs a day and up
///   to an hour after the last check, at a time also kept in `status.json`.
/// - **What DMs see** ([`Updates::status_view`]) never contacts GitHub.
/// - **An install** ([`apply::install`]) runs as a job in the background, whose progress is kept
///   here, and hands its result to `serve` ([`Updates::restart_requested`],
///   [`Updates::take_prepared`]), which stops serving and commits it.
#[derive(Debug, Clone)]
pub struct Updates {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    mode: UpdateCheckMode,
    layout: Layout,
    state: Mutex<State>,
    /// Held while `status.json` is read, changed and written, and while it is only read: so no read
    /// meets it being replaced.
    writing: Mutex<()>,
    /// When the daily check is due next, once known.
    next_daily: Mutex<Option<i64>>,
    /// The install that runs, as DMs see it, with the `admin_downloads` permit it holds: one lock
    /// for both, so whoever finds the permit taken can tell whether an install holds it.
    job: Mutex<Option<Job>>,
    /// The id the next install's job gets.
    next_job: AtomicU64,
    /// What `DATA_DIR` held when last measured, and when ([`STORAGE_FRESH`]).
    storage: Mutex<Option<(Instant, StorageView)>>,
    /// Cancelled once an install is ready and the server is to restart into it.
    restart: CancellationToken,
    /// The install that is ready, until `serve` takes it.
    prepared: Mutex<Option<Prepared>>,
    limits: Mutex<JobLimits>,
    /// What the file system says of itself, when a test says it instead.
    disk: Mutex<Option<space::Disk>>,
}

/// The install that runs: what DMs see of it, and its hold on the `admin_downloads` permit, let go
/// when it is cleared.
#[derive(Debug)]
struct Job {
    /// Which install's it is: one that ends ends only its own.
    id: u64,
    view: UpdateJobView,
    _permit: OwnedSemaphorePermit,
}

/// Who holds the `admin_downloads` permit, when it can't be had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    /// An update's install.
    Installing,
    /// A backup or an export.
    Downloading,
}

struct State {
    source: Arc<ReleaseSource>,
    /// Counted up when the source changes: a check of the source before doesn't count after.
    generation: u64,
    /// The check under way, which every caller meanwhile awaits.
    running: Option<SharedCheck>,
    /// When the last real check ended, and what it found.
    last: Option<(Instant, Result<Found, CheckError>)>,
    /// Until when GitHub said to wait, after a rate limit: no request goes out before then.
    blocked_until: Option<Instant>,
    min_interval: Duration,
    /// The running version's own signed file, once it was downloaded ([`own_release`]).
    own: Option<SignedRelease>,
}

type SharedCheck = Shared<BoxFuture<'static, Result<Found, CheckError>>>;

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State")
            .field("source", &self.source)
            .field("generation", &self.generation)
            .field("running", &self.running.is_some())
            .field("last", &self.last)
            .field("blocked_until", &self.blocked_until)
            .finish()
    }
}

impl Updates {
    /// The service for the server `config` describes. Its source is GitHub, or in `dev-tools`
    /// builds the one `LOREFORGE_DEV_UPDATE_SOURCE` names.
    pub fn new(config: &Config) -> Self {
        Self::with_source(config.update_check, &config.data_dir, initial_source())
    }

    fn with_source(mode: UpdateCheckMode, data_dir: &Path, source: ReleaseSource) -> Self {
        Self {
            inner: Arc::new(Inner {
                mode,
                layout: Layout::new(data_dir),
                state: Mutex::new(State {
                    source: Arc::new(source),
                    generation: 0,
                    running: None,
                    last: None,
                    blocked_until: None,
                    min_interval: MIN_CHECK_INTERVAL,
                    own: None,
                }),
                writing: Mutex::new(()),
                next_daily: Mutex::new(None),
                job: Mutex::new(None),
                next_job: AtomicU64::new(0),
                storage: Mutex::new(None),
                restart: CancellationToken::new(),
                prepared: Mutex::new(None),
                limits: Mutex::new(JobLimits::DEFAULT),
                disk: Mutex::new(None),
            }),
        }
    }

    /// `UPDATE_CHECK`.
    pub fn mode(&self) -> UpdateCheckMode {
        self.inner.mode
    }

    /// Checks against `source` from now on, forgetting the last check's result and any rate limit
    /// (tests).
    pub fn use_source(&self, source: ReleaseSource) {
        let mut state = self.state();
        state.source = Arc::new(source);
        state.generation += 1;
        state.running = None;
        state.last = None;
        state.blocked_until = None;
        state.own = None;
    }

    /// How long the last check's result is reused, [`MIN_CHECK_INTERVAL`] unless a test changes it.
    pub fn set_min_check_interval(&self, interval: Duration) {
        self.state().min_interval = interval;
    }

    /// The source checks go to.
    pub fn source(&self) -> Arc<ReleaseSource> {
        Arc::clone(&self.state().source)
    }

    /// How long an install's slow steps may take ([`JobLimits::DEFAULT`] unless a test changes
    /// them).
    pub fn job_limits(&self) -> JobLimits {
        *lock(&self.inner.limits)
    }

    pub fn set_job_limits(&self, limits: JobLimits) {
        *lock(&self.inner.limits) = limits;
    }

    /// What the file system of `DATA_DIR` says about its free space ([`space::disk`]).
    pub fn disk(&self) -> space::Disk {
        match *lock(&self.inner.disk) {
            Some(disk) => disk,
            None => space::disk(self.inner.layout.data_dir()),
        }
    }

    /// Says `disk` instead of asking the file system, or asks it again with `None` (tests).
    pub fn set_disk(&self, disk: Option<space::Disk>) {
        *lock(&self.inner.disk) = disk;
    }

    /// The install that runs, if one does.
    pub fn job(&self) -> Option<UpdateJobView> {
        lock(&self.inner.job).as_ref().map(|job| job.view.clone())
    }

    /// Whether an install runs: it holds the `admin_downloads` permit, so a backup, an export or
    /// another install that can't have it answers `update_in_progress`.
    pub fn installing(&self) -> bool {
        lock(&self.inner.job).is_some()
    }

    /// The `admin_downloads` permit for a backup or an export, or who holds it: asked under the
    /// lock an install takes and lets go of the permit under, so the answer is never a backup's
    /// while an install holds it, nor the other way round.
    pub fn take_download_permit(&self, downloads: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, Busy> {
        let job = lock(&self.inner.job);
        Arc::clone(downloads).try_acquire_owned().map_err(|_| {
            if job.is_some() {
                Busy::Installing
            } else {
                Busy::Downloading
            }
        })
    }

    /// Starts an install's job, `view`, with the `admin_downloads` permit, or says who holds it. The
    /// job's id, which ends it.
    fn begin_job(&self, downloads: &Arc<Semaphore>, view: UpdateJobView) -> Result<u64, Busy> {
        let mut job = lock(&self.inner.job);
        let permit = Arc::clone(downloads).try_acquire_owned().map_err(|_| {
            if job.is_some() {
                Busy::Installing
            } else {
                Busy::Downloading
            }
        })?;
        let id = self.inner.next_job.fetch_add(1, Ordering::Relaxed);
        *job = Some(Job {
            id,
            view,
            _permit: permit,
        });
        Ok(id)
    }

    /// Ends the install's job `id`, letting go of its permit; never another install's.
    fn end_job(&self, id: u64) {
        lock(&self.inner.job).take_if(|job| job.id == id);
    }

    /// Changes what DMs see of the install's job `id`, while it runs.
    fn change_job(&self, id: u64, change: impl FnOnce(&mut UpdateJobView)) {
        if let Some(job) = lock(&self.inner.job).as_mut().filter(|job| job.id == id) {
            change(&mut job.view);
        }
    }

    /// What `DATA_DIR` holds ([`crate::backup::storage`]), measured again once [`STORAGE_FRESH`] has
    /// passed, but never while an install runs: it measured when it started, and its own files
    /// don't count.
    fn storage(&self) -> StorageView {
        if let Some((at, storage)) = lock(&self.inner.storage).as_ref()
            && (at.elapsed() < STORAGE_FRESH || self.installing())
        {
            return *storage;
        }
        self.measure_storage()
    }

    /// What `DATA_DIR` holds, measured now.
    fn measure_storage(&self) -> StorageView {
        let storage = crate::backup::storage(self.inner.layout.data_dir());
        *lock(&self.inner.storage) = Some((Instant::now(), storage));
        storage
    }

    /// Completes once an install is ready and the server is to restart into it: `serve` then stops
    /// accepting connections, drains, and commits it ([`Updates::take_prepared`]).
    pub fn restart_requested(&self) -> impl Future<Output = ()> + Send + 'static {
        self.inner.restart.clone().cancelled_owned()
    }

    /// The install that is ready, once [`Updates::restart_requested`] completed.
    pub fn take_prepared(&self) -> Option<Prepared> {
        lock(&self.inner.prepared).take()
    }

    fn request_restart(&self, prepared: Prepared) {
        *lock(&self.inner.prepared) = Some(prepared);
        self.inner.restart.cancel();
    }

    /// What an install goes by: what a check of GitHub finds, its manifest verified in this
    /// process, never what `status.json` remembers. Like any check it shares the one under way,
    /// takes the last one's result when that ended less than [`MIN_CHECK_INTERVAL`] ago, and asks
    /// nothing while a rate limit lasts, so installs tried again and again cost GitHub no more
    /// than checks do; otherwise it asks GitHub, and what it finds is remembered like a check's,
    /// so a release that is no longer the latest shows the one that is.
    async fn check_for_install(&self) -> Result<Found, CheckError> {
        self.checked().await
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Asks the source for a newer release and remembers what it found (`status.json`). Refused
    /// with `UPDATE_CHECK=off`. A check while another runs waits for that one, and one within
    /// [`MIN_CHECK_INTERVAL`] of the last gets its result again: GitHub is asked at most once in
    /// that time. After a rate limit, nothing is asked until the wait GitHub named is over, and the
    /// minimum interval too: the rate limit names the longer of the two, and a check meanwhile
    /// answers it with the time left. The request runs on its own task, so a caller that goes away
    /// doesn't stop it.
    pub async fn check(&self) -> Result<(), CheckFailed> {
        if self.inner.mode == UpdateCheckMode::Off {
            return Err(CheckFailed::Off);
        }
        self.checked().await.map(drop).map_err(CheckFailed::Check)
    }

    /// What GitHub says: the last real check's result when it ended less than the minimum interval
    /// ago, the rate limit while it lasts, or else what a real check finds (the one under way, or
    /// a new one).
    async fn checked(&self) -> Result<Found, CheckError> {
        let flight = {
            let mut state = self.state();
            if let Some(until) = state.blocked_until {
                let left = until.saturating_duration_since(Instant::now());
                if !left.is_zero() {
                    return Err(CheckError::RateLimited {
                        retry_after_secs: whole_secs(left),
                    });
                }
            }
            if let Some((at, result)) = &state.last
                && at.elapsed() < state.min_interval
            {
                return result.clone();
            }
            match &state.running {
                Some(running) => running.clone(),
                None => {
                    let generation = state.generation;
                    let source = Arc::clone(&state.source);
                    let this = self.clone();
                    // The task ends the check itself, so its result counts from when it ended
                    // even when every caller went away meanwhile.
                    let task = tokio::spawn(async move {
                        let result = this.check_now(&source).await;
                        finish(&this.inner, generation, result)
                    });
                    let inner = Arc::downgrade(&self.inner);
                    let flight = async move {
                        task.await.unwrap_or_else(|err| {
                            let result = Err(CheckError::Unavailable(format!("the check stopped: {err}")));
                            match inner.upgrade() {
                                Some(inner) => finish(&inner, generation, result),
                                None => result,
                            }
                        })
                    }
                    .boxed()
                    .shared();
                    state.running = Some(flight.clone());
                    flight
                }
            }
        };
        flight.await
    }

    /// One real check, its result written to `status.json`.
    async fn check_now(&self, source: &ReleaseSource) -> Result<Found, CheckError> {
        let current = Version::parse(version::current())
            .map_err(|err| CheckError::Unavailable(format!("the running version can't be read: {err}")))?;
        let previous = self.read_status().await.latest;
        let checked = github::check(source, &current, previous.as_ref()).await;
        let at = now_ms();
        log_check(&checked);
        let this = self.clone();
        let record = checked.clone();
        let written = tokio::task::spawn_blocking(move || this.record(at, &record)).await;
        match written {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(error = %err, "could not remember the update check"),
            Err(err) => tracing::warn!(error = %err, "could not remember the update check"),
        }
        checked.found
    }

    /// Writes what `checked` found at `at` into `status.json`, and when the daily check is due next.
    fn record(&self, at: i64, checked: &Checked) -> io::Result<()> {
        let next_daily =
            (self.inner.mode == UpdateCheckMode::Daily).then(|| at + DAILY_INTERVAL_MS + jitter());
        if let Some(due) = next_daily {
            *self.next_daily() = Some(due);
        }
        self.change_status(|status| {
            match &checked.remember {
                Remember::Keep => {}
                Remember::Forget => status.latest = None,
                Remember::Set(latest) => status.latest = Some(latest.clone()),
            }
            let outcome = match &checked.found {
                Ok(Found::UpToDate) => {
                    status.available = None;
                    CheckOutcome::UpToDate
                }
                Ok(Found::Available(release)) => {
                    status.available = Some(Available::Release(release.manifest().to_stored()));
                    CheckOutcome::Available
                }
                Ok(Found::NewerFormat(version)) => {
                    status.available = Some(Available::NewerFormat {
                        version: version.to_string(),
                    });
                    CheckOutcome::Available
                }
                // What an earlier check found stays: nothing new is known about it.
                Err(CheckError::Unavailable(_)) => CheckOutcome::Unavailable,
                Err(CheckError::RateLimited { .. }) => CheckOutcome::RateLimited,
                Err(CheckError::Unverified { .. }) => {
                    status.available = None;
                    CheckOutcome::Unverified
                }
            };
            status.last_check = Some(LastCheck { at, outcome });
            if next_daily.is_some() {
                status.next_check_at = next_daily;
            }
        })
    }

    fn next_daily(&self) -> MutexGuard<'_, Option<i64>> {
        self.inner
            .next_daily
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `status.json`, or an empty status.
    async fn read_status(&self) -> Status {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.stored_status())
            .await
            .unwrap_or_default()
    }

    /// What `status.json` holds, or an empty status. Read under the lock its writes take: a read
    /// that met the file being replaced would find another file than the one it looked at, and take
    /// it for no status at all ([`layout::open_regular`]).
    pub fn stored_status(&self) -> Status {
        let _writing = self
            .inner
            .writing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        status::read(&self.inner.layout)
    }

    /// Reads `status.json`, changes it and writes it back, one writer at a time. Makes `updates/`
    /// with its `launch.json` first when `updates/` isn't there ([`launch_state::init`]). Into an
    /// `updates/` that is there it only writes `status.json`, which the launcher never reads: a
    /// `launch.json` lost meanwhile is the launcher's to rebuild at the next start, from the
    /// installed releases.
    pub fn change_status(&self, change: impl FnOnce(&mut Status)) -> io::Result<()> {
        let _writing = self
            .inner
            .writing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !layout::is_real_dir(&self.inner.layout.updates())? {
            launch_state::init(&self.inner.layout)?;
        }
        let mut status = status::read(&self.inner.layout);
        change(&mut status);
        status::write(&self.inner.layout, &status)
    }

    /// Runs the daily check when it is due (`UPDATE_CHECK=daily`; otherwise nothing happens). Called
    /// every minute by the server's housekeeping. The first call settles when it is due, from
    /// `status.json` ([`daily_due`]), and keeps that there.
    pub async fn daily_tick(&self, now: i64) {
        if self.inner.mode != UpdateCheckMode::Daily {
            return;
        }
        let known = *self.next_daily();
        let due = match known {
            Some(due) => due,
            None => {
                let status = self.read_status().await;
                let due = daily_due(
                    now,
                    status.next_check_at,
                    status.last_check.map(|check| check.at),
                    jitter(),
                );
                *self.next_daily() = Some(due);
                if status.next_check_at != Some(due) {
                    let this = self.clone();
                    let saved = tokio::task::spawn_blocking(move || {
                        this.change_status(|status| status.next_check_at = Some(due))
                    })
                    .await;
                    if !matches!(saved, Ok(Ok(()))) {
                        tracing::warn!("could not remember when the daily update check is due");
                    }
                }
                due
            }
        };
        if now < due {
            return;
        }
        match self.check().await {
            Ok(()) => {}
            Err(err) => tracing::debug!(error = %err, "the daily update check found nothing to offer"),
        }
        // A check records when the next is due; should that have failed, try again tomorrow
        // anyway rather than every minute.
        let mut next = self.next_daily();
        if next.is_none_or(|next| next <= now) {
            *next = Some(now + DAILY_INTERVAL_MS + jitter());
        }
    }

    /// What DMs see: the running version, whether an install is possible here, the last check and
    /// what it found, and the last update's result. Reads `status.json` and the file system, never
    /// the network.
    pub async fn status_view(&self) -> io::Result<UpdateStatusView> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.status_view_now())
            .await
            .map_err(io::Error::other)
    }

    fn status_view_now(&self) -> UpdateStatusView {
        let source = self.source();
        let status = self.stored_status();
        let host = Host::this();
        let disk = self.disk();
        let available = status
            .available
            .and_then(|available| available_view(available, &host, &source, || self.storage(), &disk));
        UpdateStatusView {
            current_version: version::current().to_owned(),
            variant: match host.variant {
                manifest::Variant::Base => UpdateVariant::Base,
                manifest::Variant::Rag => UpdateVariant::Rag,
            },
            checks: self.inner.mode,
            install: install_support(self.inner.mode, &source, &disk),
            last_check: status.last_check.map(|check| UpdateLastCheckView {
                at: check.at,
                outcome: match check.outcome {
                    CheckOutcome::UpToDate => UpdateCheckOutcome::UpToDate,
                    CheckOutcome::Available => UpdateCheckOutcome::Available,
                    CheckOutcome::Unavailable => UpdateCheckOutcome::Unavailable,
                    CheckOutcome::RateLimited => UpdateCheckOutcome::RateLimited,
                    CheckOutcome::Unverified => UpdateCheckOutcome::Unverified,
                },
            }),
            available,
            job: self.job(),
            last_result: status.last_result.map(|result| UpdateResultView {
                kind: match result.kind {
                    ResultKind::Updated => UpdateResultKind::Updated,
                    ResultKind::RolledBack => UpdateResultKind::RolledBack,
                    ResultKind::Failed => UpdateResultKind::Failed,
                },
                from: result.from,
                to: result.to,
                at: result.at,
                reason: result.reason,
            }),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Ends the check of `generation`, unless the source changed meanwhile: its result counts as the
/// last one, and a rate limit holds every request back until its wait is over. That wait is at
/// least the minimum interval, since no request goes out sooner anyway: so the wait a rate limit
/// names is always the one that holds, and a check meanwhile answers what is left of it. Returns
/// `result`, a rate limit with that wait.
fn finish(inner: &Inner, generation: u64, result: Result<Found, CheckError>) -> Result<Found, CheckError> {
    let mut state = inner
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.generation != generation {
        return result;
    }
    let now = Instant::now();
    let result = match result {
        Err(CheckError::RateLimited { retry_after_secs }) => {
            let wait = Duration::from_secs(retry_after_secs).max(state.min_interval);
            state.blocked_until = now.checked_add(wait);
            Err(CheckError::RateLimited {
                retry_after_secs: whole_secs(wait),
            })
        }
        result => result,
    };
    state.last = Some((now, result.clone()));
    state.running = None;
    result
}

/// `duration` in seconds, rounded up.
fn whole_secs(duration: Duration) -> u64 {
    duration.as_secs() + u64::from(duration.subsec_nanos() > 0)
}

fn log_check(checked: &Checked) {
    match &checked.found {
        Ok(Found::UpToDate) => tracing::info!("checked for updates: this is the latest release"),
        Ok(Found::Available(release)) => {
            tracing::info!(version = %release.manifest().version, "checked for updates: a newer release is available");
        }
        Ok(Found::NewerFormat(version)) => {
            tracing::info!(%version, "checked for updates: a newer release needs a newer image");
        }
        Err(err @ CheckError::Unverified { .. }) => {
            tracing::warn!(error = %err, "checked for updates: the newer release didn't verify and is not offered");
        }
        Err(err) => tracing::warn!(error = %err, "could not check for updates"),
    }
}

/// When the daily check is due, for a server that doesn't know yet (it just started): the time
/// `stored` in `status.json`, unless that lies further ahead than a check could ever have set it (a
/// clock that was ahead); else a day and `jitter` after the `last_check`. Either way no sooner than
/// [`FIRST_DAILY_DELAY_MS`] and `jitter` from `now`: no start ever checks at once, also when the
/// stored time passed while the server was stopped or the daily check was off, or a start keeps
/// crashing before its check is recorded.
pub fn daily_due(now: i64, stored: Option<i64>, last_check: Option<i64>, jitter: i64) -> i64 {
    let latest = now.saturating_add(DAILY_INTERVAL_MS + DAILY_JITTER_MS);
    let soonest = now.saturating_add(FIRST_DAILY_DELAY_MS + jitter);
    if let Some(due) = stored.filter(|due| *due <= latest) {
        return due.max(soonest);
    }
    let after_last = last_check
        .filter(|at| *at <= now)
        .map_or(soonest, |at| at.saturating_add(DAILY_INTERVAL_MS + jitter));
    soonest.max(after_last).min(latest)
}

/// A random time below [`DAILY_JITTER_MS`].
fn jitter() -> i64 {
    let mut bytes = [0_u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return 0;
    }
    let spread = DAILY_JITTER_MS.unsigned_abs();
    i64::try_from(u64::from_le_bytes(bytes) % spread).unwrap_or(0)
}

/// Whether this server can install an update in the app at all.
fn install_support(mode: UpdateCheckMode, source: &ReleaseSource, disk: &space::Disk) -> UpdateInstallView {
    let reason = if !cfg!(unix) || version::TARGET.is_none() {
        Some(UpdateInstallReason::Platform)
    } else if mode == UpdateCheckMode::Off {
        Some(UpdateInstallReason::ChecksOff)
    } else if source.roots().is_empty() {
        Some(UpdateInstallReason::NoKey)
    } else if disk.noexec {
        Some(UpdateInstallReason::Noexec)
    } else {
        None
    };
    UpdateInstallView {
        supported: reason.is_none(),
        reason,
    }
}

/// The release a check found, as DMs see it now: `None` once it is no newer than the running
/// version, or when what was stored can't be read.
fn available_view(
    available: Available,
    host: &Host,
    source: &ReleaseSource,
    storage: impl FnOnce() -> StorageView,
    disk: &space::Disk,
) -> Option<UpdateAvailableView> {
    let newer = |version: &Version| version.cmp_precedence(&host.current).is_gt();
    let (manifest, blocked) = match available {
        Available::NewerFormat { version } => {
            let version = manifest::parse_release_version(&version).filter(newer)?;
            let storage = storage();
            return Some(UpdateAvailableView {
                version: version.to_string(),
                published_at: None,
                notes: String::new(),
                release_url: source.release_url(&format!("v{version}")),
                required_free_bytes: space::required_free_bytes(0, 0, &storage),
                free_bytes: disk.free_bytes,
                blocked_by: Some(UpdateBlocker::Image),
                image_reason: None,
            });
        }
        Available::Release(stored) => match Manifest::from_stored(stored) {
            Ok(manifest) => {
                let blocked = manifest::shown_installability(&manifest, host).err();
                (manifest, blocked)
            }
            Err(err) => {
                tracing::warn!(error = %err, "the remembered update can't be read; check again");
                return None;
            }
        },
    };
    let (blocked_by, image_reason) = match blocked {
        None => (None, None),
        Some(Blocked::NotNewer) => return None,
        Some(Blocked::ImageRequired(reason)) => (Some(UpdateBlocker::Image), Some(reason)),
        Some(Blocked::Runtime) => (Some(UpdateBlocker::Runtime), None),
        Some(Blocked::LauncherTooOld) => (Some(UpdateBlocker::Launcher), None),
        Some(Blocked::SourcebooksContract) => (Some(UpdateBlocker::Sourcebooks), None),
        Some(Blocked::NoAsset) => (Some(UpdateBlocker::Platform), None),
    };
    let (download, binary) = host
        .target
        .and_then(|target| manifest.asset(target, host.variant))
        .map_or((0, 0), |asset| (asset.size, asset.binary_size));
    let storage = storage();
    Some(UpdateAvailableView {
        version: manifest.version.to_string(),
        published_at: Some(manifest.published_at),
        release_url: source.release_url(&manifest.tag),
        notes: manifest.notes,
        required_free_bytes: space::required_free_bytes(download, binary, &storage),
        free_bytes: disk.free_bytes,
        blocked_by,
        image_reason,
    })
}

/// The source a new server checks: GitHub, or in `dev-tools` builds the one
/// `LOREFORGE_DEV_UPDATE_SOURCE` names.
fn initial_source() -> ReleaseSource {
    #[cfg(feature = "dev-tools")]
    if let Some(source) = dev::source() {
        return source;
    }
    ReleaseSource::github()
}

/// `LOREFORGE_DEV_UPDATE_SOURCE`, in `dev-tools` builds only (development and end-to-end tests,
/// never the release image): an `http` or `https` base URL that answers like GitHub, for the API
/// and the release files, checked with the keys a `dev-tools` build trusts (the development key
/// included).
#[cfg(feature = "dev-tools")]
mod dev {
    use super::github::ReleaseSource;
    use super::keys::trust_roots;

    pub(super) const ENV_SOURCE: &str = "LOREFORGE_DEV_UPDATE_SOURCE";

    pub(super) fn source() -> Option<ReleaseSource> {
        let raw = std::env::var_os(ENV_SOURCE)?;
        let parsed = raw
            .to_str()
            .ok_or_else(|| "it is not valid UTF-8".to_owned())
            .and_then(|base| ReleaseSource::serving(base.trim(), trust_roots()));
        Some(match parsed {
            Ok(source) => {
                tracing::warn!(
                    source = %source.latest_url(),
                    "checking for updates at a development source, not GitHub ({ENV_SOURCE})"
                );
                source
            }
            Err(err) => {
                tracing::warn!(error = %err, "{ENV_SOURCE} can't be used, so update checks reach nothing");
                ReleaseSource::unreachable()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const NOW: i64 = 1_764_400_000_000;

    #[test]
    fn the_daily_check_keeps_the_time_it_stored() {
        // Ahead, and at the latest a check could have set.
        for stored in [NOW + 3_600_000, NOW + DAILY_INTERVAL_MS + DAILY_JITTER_MS] {
            assert_eq!(daily_due(NOW, Some(stored), Some(NOW - 1), 7), stored);
        }
    }

    #[test]
    fn a_stored_time_that_passed_waits_as_a_first_check_does() {
        // Overdue (the server was stopped, or the daily check off, when it came), or too soon after
        // the start: never at once.
        let jitter = 25 * MINUTE_MS;
        for stored in [NOW - 5_000, NOW - 14 * DAILY_INTERVAL_MS, NOW, NOW + MINUTE_MS] {
            assert_eq!(
                daily_due(NOW, Some(stored), Some(NOW - DAILY_INTERVAL_MS), jitter),
                NOW + FIRST_DAILY_DELAY_MS + jitter,
                "{stored}"
            );
        }
    }

    #[test]
    fn a_stored_time_too_far_ahead_is_replaced() {
        let far = NOW + 3 * DAILY_INTERVAL_MS;
        assert_eq!(daily_due(NOW, Some(far), None, 0), NOW + FIRST_DAILY_DELAY_MS);
        // A day after the last check, never later than a check could have set.
        assert_eq!(
            daily_due(NOW, Some(far), Some(NOW - DAILY_INTERVAL_MS / 2), 1_000),
            NOW + DAILY_INTERVAL_MS / 2 + 1_000
        );
    }

    #[test]
    fn without_a_stored_time_the_check_comes_a_day_after_the_last_but_never_at_once() {
        let jitter = 25 * MINUTE_MS;
        // Never checked: some minutes after the start.
        assert_eq!(
            daily_due(NOW, None, None, jitter),
            NOW + FIRST_DAILY_DELAY_MS + jitter
        );
        // Checked an hour ago: a day after that.
        assert_eq!(
            daily_due(NOW, None, Some(NOW - 3_600_000), jitter),
            NOW - 3_600_000 + DAILY_INTERVAL_MS + jitter
        );
        // Checked a week ago: still not at once.
        assert_eq!(
            daily_due(NOW, None, Some(NOW - 7 * DAILY_INTERVAL_MS), jitter),
            NOW + FIRST_DAILY_DELAY_MS + jitter
        );
        // A last check in the future (a clock that was ahead) counts as none.
        assert_eq!(
            daily_due(NOW, None, Some(NOW + 5 * DAILY_INTERVAL_MS), 0),
            NOW + FIRST_DAILY_DELAY_MS
        );
    }

    fn job(version: &str) -> UpdateJobView {
        UpdateJobView {
            version: version.to_owned(),
            step: loreforge_domain::admin::UpdateJobStep::Check,
            done_bytes: None,
            total_bytes: None,
            started_at: 1,
        }
    }

    #[test]
    fn whoever_finds_the_download_permit_taken_learns_who_holds_it() {
        let dir = tempfile::tempdir().unwrap();
        let updates = Updates::with_source(UpdateCheckMode::Manual, dir.path(), ReleaseSource::unreachable());
        let downloads = Arc::new(Semaphore::new(1));

        // A backup holds it.
        let backup = updates.take_download_permit(&downloads).unwrap();
        assert_eq!(
            updates.begin_job(&downloads, job("9.9.9")),
            Err(Busy::Downloading)
        );
        assert_eq!(
            updates.take_download_permit(&downloads).err(),
            Some(Busy::Downloading)
        );
        assert!(!updates.installing());
        drop(backup);

        // An install holds it, from the moment its job shows until it is cleared.
        let id = updates.begin_job(&downloads, job("9.9.9")).unwrap();
        assert!(updates.installing());
        assert_eq!(
            updates.take_download_permit(&downloads).err(),
            Some(Busy::Installing)
        );
        assert_eq!(
            updates.begin_job(&downloads, job("9.9.10")),
            Err(Busy::Installing)
        );
        assert_eq!(updates.job().unwrap().version, "9.9.9");
        updates.end_job(id);
        assert!(updates.job().is_none());
        drop(updates.take_download_permit(&downloads).unwrap());
    }

    #[test]
    fn an_install_that_ends_ends_only_its_own_job() {
        let dir = tempfile::tempdir().unwrap();
        let updates = Updates::with_source(UpdateCheckMode::Manual, dir.path(), ReleaseSource::unreachable());
        let downloads = Arc::new(Semaphore::new(1));
        let first = updates.begin_job(&downloads, job("9.9.9")).unwrap();
        updates.end_job(first);
        // The next install took the permit at once: the first one ending again, or changing what
        // DMs see, leaves it alone.
        let second = updates.begin_job(&downloads, job("9.9.10")).unwrap();
        assert_ne!(first, second);
        updates.end_job(first);
        updates.change_job(first, |job| job.done_bytes = Some(1));
        assert_eq!(updates.job(), Some(job("9.9.10")));
        assert_eq!(
            updates.take_download_permit(&downloads).err(),
            Some(Busy::Installing)
        );
        updates.change_job(second, |job| job.done_bytes = Some(2));
        assert_eq!(updates.job().unwrap().done_bytes, Some(2));
        updates.end_job(second);
        assert!(!updates.installing());
    }

    #[test]
    fn what_the_data_directory_holds_is_measured_once_a_minute_and_not_during_an_install() {
        let dir = tempfile::tempdir().unwrap();
        let updates = Updates::with_source(UpdateCheckMode::Manual, dir.path(), ReleaseSource::unreachable());
        let assets = dir.path().join("assets");
        std::fs::create_dir(&assets).unwrap();
        std::fs::write(assets.join("a"), [0_u8; 100]).unwrap();
        assert_eq!(updates.storage().assets_bytes, 100);
        std::fs::write(assets.join("b"), [0_u8; 50]).unwrap();
        assert_eq!(updates.storage().assets_bytes, 100, "measured a moment ago");
        assert_eq!(updates.measure_storage().assets_bytes, 150);
        // An old measure is taken again, unless an install runs.
        let old = Instant::now().checked_sub(STORAGE_FRESH * 2).unwrap();
        lock(&updates.inner.storage).as_mut().unwrap().0 = old;
        let downloads = Arc::new(Semaphore::new(1));
        let id = updates.begin_job(&downloads, job("9.9.9")).unwrap();
        std::fs::write(assets.join("c"), [0_u8; 25]).unwrap();
        assert_eq!(updates.storage().assets_bytes, 150);
        updates.end_job(id);
        assert_eq!(updates.storage().assets_bytes, 175);
    }

    #[test]
    fn a_status_write_leaves_a_lost_launch_state_to_the_launcher() {
        let dir = tempfile::tempdir().unwrap();
        let updates = Updates::with_source(UpdateCheckMode::Daily, dir.path(), ReleaseSource::unreachable());
        let layout = Layout::new(dir.path());
        let ran = |status: &mut Status| status.next_check_at = Some(7);
        // The first write makes `updates/` with its state first.
        updates.change_status(ran).unwrap();
        assert_eq!(
            launch_state::read(&layout).unwrap(),
            launch_state::Stored::V1(launch_state::LaunchState::default())
        );
        // A state lost while an installed release runs: the next start's launcher rebuilds it from
        // the release (rule R3), so no write puts an empty one in its place.
        let release = layout::ReleaseVersion::parse("1.3.0").unwrap();
        std::fs::create_dir(layout.version_dir(&release)).unwrap();
        std::fs::remove_file(layout.launch_file()).unwrap();
        updates
            .change_status(|status| status.next_check_at = Some(8))
            .unwrap();
        assert_eq!(status::read(&layout).next_check_at, Some(8));
        assert_eq!(
            launch_state::read(&layout).unwrap(),
            launch_state::Stored::Missing
        );
    }

    /// DMs' pages poll the status while an install writes it: a read never meets the file being
    /// replaced, which would read as no status at all.
    #[test]
    fn the_status_is_never_read_halfway_through_its_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let updates = Updates::with_source(UpdateCheckMode::Manual, dir.path(), ReleaseSource::unreachable());
        updates
            .change_status(|status| status.next_check_at = Some(0))
            .unwrap();
        let writer = std::thread::spawn({
            let updates = updates.clone();
            move || {
                for n in 1..=200 {
                    updates
                        .change_status(|status| status.next_check_at = Some(n))
                        .unwrap();
                }
            }
        });
        let mut reads = 0;
        while !writer.is_finished() {
            assert!(
                updates.stored_status().next_check_at.is_some(),
                "after {reads} reads"
            );
            assert!(updates.status_view_now().last_check.is_none());
            reads += 1;
        }
        writer.join().unwrap();
    }

    #[test]
    fn the_jitter_stays_within_the_hour() {
        for _ in 0..1000 {
            assert!((0..DAILY_JITTER_MS).contains(&jitter()));
        }
    }

    #[test]
    fn installs_need_a_platform_checks_a_key_and_a_data_directory_that_runs_programs() {
        let with_key =
            github::ReleaseSource::serving("http://127.0.0.1:1", test_support::Signer::new().roots())
                .unwrap();
        let disk = space::Disk {
            free_bytes: Some(1),
            noexec: false,
        };
        let manual = UpdateCheckMode::Manual;
        let supported = install_support(manual, &with_key, &disk);
        if cfg!(unix) && version::TARGET.is_some() {
            assert_eq!(
                supported,
                UpdateInstallView {
                    supported: true,
                    reason: None
                }
            );
            assert_eq!(
                install_support(UpdateCheckMode::Daily, &with_key, &disk),
                supported
            );
            assert_eq!(
                install_support(UpdateCheckMode::Off, &with_key, &disk),
                UpdateInstallView {
                    supported: false,
                    reason: Some(UpdateInstallReason::ChecksOff)
                }
            );
            assert_eq!(
                install_support(manual, &ReleaseSource::unreachable(), &disk).reason,
                Some(UpdateInstallReason::NoKey)
            );
            let noexec = space::Disk { noexec: true, ..disk };
            assert_eq!(
                install_support(manual, &with_key, &noexec).reason,
                Some(UpdateInstallReason::Noexec)
            );
        } else {
            assert_eq!(supported.reason, Some(UpdateInstallReason::Platform));
        }
    }
}
