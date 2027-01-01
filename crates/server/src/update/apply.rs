//! The install job (ADR-141): what happens between a DM's "Install update" and the restart into the
//! new version.
//!
//! [`install`] runs in the request (`POST /api/v1/admin/updates/install`), and its refusals are
//! the request's errors:
//! 1. **check:** this server can install updates at all (unix, a release key, a `DATA_DIR` that
//!    may hold programs, `UPDATE_CHECK` not `off`); no other install, backup or export runs (it
//!    takes the `admin_downloads` permit, and holds it until the job ends); `launch.json` lets a
//!    trial from the running release be committed; a check of GitHub (the one under way, one less
//!    than a minute old, or a new one: `Updates::check_for_install`), its manifest verified in
//!    this process and never taken from what `status.json` remembers, finds the version asked for
//!    the latest release, and installable here.
//! 2. **space:** `statvfs` shows the free space the install needs ([`space::required_free_bytes`]).
//!
//! Then `updates/` and its `launch.json` exist ([`launch_state::init`], before anything else is put
//! there), `status.json` says the install is pending, and the job runs in the background:
//! 3. **download** into `updates/.staging-<version>-<random>/`: the `.gz` capped at its signed size
//!    and hashed while it streams ([`github::download`]);
//! 4. **verify:** unpacked (gzip) capped at the binary's signed size, its SHA-256 checked, mode
//!    0755, synced; `release.json` and its signature written as they were verified, and the whole
//!    directory checked the way the launcher checks an installed release
//!    ([`layout::verify_staged`]), with this version's keys: the launcher, the image's binary,
//!    checks it again with its own before it starts it (every release carries endorsements from
//!    the keys supported images embed, ADR-140), and one it can't verify is rolled back before it
//!    ran;
//! 5. **test:** the new binary's `preflight` on a scratch copy of the database
//!    (`updates/.preflight-<random>/`, `VACUUM INTO` on a reader), started with the server's own
//!    environment, `LOREFORGE_LAUNCHED=1` and `DATA_DIR` pointed at the scratch directory, through
//!    `nice -n 10` where there is one, killed after [`JobLimits::preflight`]. It must answer `ok`
//!    with the release's version and no more unreadable rows than this version's own scan of the
//!    live database; its migration time gives the trial its deadline
//!    ([`trial::deadline_for_migration`]), and an update whose migration would need longer than a
//!    trial may take is refused;
//! 6. **backup:** a pre-update backup in `backups/`, keeping the newest of the last two versions
//!    backed up ([`backup::prune_pre_update`]: a try again from the same version replaces the
//!    backup of the last one);
//! 7. **settle:** up to [`JobLimits::settle`] for map images being processed (a restart would cut
//!    them short and count an attempt);
//! 8. **restart:** `.cli.lock` held exclusively (waiting up to [`JobLimits::commands`] for commands
//!    that have the database open), then the server is asked to restart ([`Prepared`]).
//!
//! A failure in steps 3 to 8 removes the staging and scratch directories (the backup stays: it is
//! of the database that runs on), records `failed` with its reason in `status.json`, and the
//! server serves on, never having stopped. So does a server that stops meanwhile
//! (`interrupted`), and one killed meanwhile is recorded so at its next start
//! ([`super::trial::reconcile`]).
//!
//! **The restart** is `serve`'s: it stops accepting connections and drains (10 s), stops the
//! background work, and then, on the single writer connection, which it keeps until it execs:
//! [`Prepared::snapshot`] (`VACUUM INTO` the staging directory's `rollback.db`, synced and checked
//! whole), and [`Snapshotted::commit`]: the staging directory renamed to `updates/<version>`, and
//! `launch.json` written with the trial (`from` the running release or `null`, no attempts yet,
//! the deadline, no `rolledBack`). **That write is the commit point.** The database closes with the
//! writer still held, so no edit can land after the snapshot, and `main` execs the image's binary
//! ([`Restart`]), whose launcher starts the trial. A failure before the commit point removes the
//! snapshot and the directory first, records `failed` (`snapshot_failed`), and restarts into the
//! version that ran: the server has stopped by then, and starting it again is a plain restart. A
//! stop asked for meanwhile wins, also while the restart waits for the writer or takes the
//! snapshot ([`finish`]), and so does one that comes after the commit, until the runtime shuts
//! down ([`Restart::stop_asked`]).

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use loreforge_domain::admin::{UpdateCheckMode, UpdateInstallReason, UpdateJobStep, UpdateJobView};
use sha2::{Digest, Sha256};
use sqlx::Sqlite;
use sqlx::pool::PoolConnection;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::command_lock::{self, CommandLockError};
use super::github::{self, CheckError, Found, SignedRelease};
use super::launch_state::{self, LaunchState, Stored, Trial};
use super::launcher::{ENV_LAUNCHED, ENV_TRIAL, is_launched};
use super::layout::{self, Layout, ReleaseVersion, Snapshot};
use super::manifest::{self, Asset, Blocked, Host};
use super::status::{self, LastResult, Pending, ResultKind};
use super::{Busy, Inner, Updates, preflight, space, trial};
use crate::app::AppState;
use crate::backup;
use crate::clock::now_ms;
use crate::config::DATABASE_FILE;
use crate::db::Db;
use crate::version;

/// How long the job's slow steps may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobLimits {
    /// The new version's test on a copy of the database.
    pub preflight: Duration,
    /// Waiting for map images being processed: then the restart goes ahead anyway.
    pub settle: Duration,
    /// Waiting for commands that have the database open.
    pub commands: Duration,
    /// Waiting for the single writer connection once the server has stopped serving.
    pub writer: Duration,
}

impl JobLimits {
    pub const DEFAULT: Self = Self {
        preflight: Duration::from_secs(20 * 60),
        settle: Duration::from_secs(5 * 60),
        commands: Duration::from_secs(60),
        writer: Duration::from_secs(10),
    };
}

impl Default for JobLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// `nice`, which runs the preflight at a lower priority than the server, where it exists.
const NICE: &str = "/usr/bin/nice";
/// What `nice` exits with when it can't run the program (POSIX: found, but couldn't be invoked).
const EXIT_CANNOT_INVOKE: i32 = 126;
/// How often a start of the preflight that may have met the binary still open for writing (in a
/// fork of another thread, until its exec) is tried again, 50 ms apart.
const BUSY_RETRIES: u32 = 20;
/// The most of the preflight's stdout read: its result is one line.
const MAX_STDOUT_BYTES: usize = 64 * 1024;
/// The most of the preflight's stderr kept for the log (its end).
const STDERR_TAIL_BYTES: usize = 2 * 1024;
/// The name of the download in the staging directory, until it is unpacked.
const DOWNLOAD_FILE: &str = "loreforge.gz";
/// How long closing the database waits for its connections once the snapshot is committed.
const DB_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Why an install wasn't started: the request's error.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("update checks are off (UPDATE_CHECK=off)")]
    ChecksOff,
    #[error("this server can't install updates in the app ({0:?})")]
    NotSupported(UpdateInstallReason),
    #[error("the release has no binary for this platform and variant")]
    NoAsset,
    #[error("an update is being installed")]
    InProgress,
    #[error("a backup or export is being prepared")]
    DownloadInProgress,
    #[error("the Discord recorder is recording")]
    Recording,
    #[error("{0} is not the latest release that verifies")]
    Stale(ReleaseVersion),
    /// `launch.json` doesn't name the running release as active (the image's binary runs while
    /// an installed release is active, after a start that couldn't run it), has a trial, or a
    /// rollback a start couldn't record for DMs yet; or it is lost beside installed releases,
    /// which the launcher rebuilds it from: a trial from here couldn't be committed.
    #[error("the server isn't running the release launch.json names as active; restart it first")]
    RestartNeeded,
    #[error(transparent)]
    NeedsImage(Blocked),
    #[error("DATA_DIR has {free} bytes free, and the install needs {required}")]
    NoSpace { required: u64, free: u64 },
    #[error(transparent)]
    Check(#[from] CheckError),
    #[error("DATA_DIR/updates can't be prepared: {0}")]
    Io(#[from] io::Error),
}

/// Why an install that started stopped: the `reason` of its `failed` result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailReason {
    /// The server stopped, or was killed, before the restart.
    Interrupted,
    /// The download couldn't be fetched.
    Unavailable,
    /// The download isn't what the release signed.
    Unverified,
    /// A file couldn't be written (a full disk, say).
    Storage,
    /// The new binary can't run from `DATA_DIR` (mounted `noexec`).
    Noexec,
    /// This version couldn't read the live database to judge the new one's test by (it was busy,
    /// say): nothing is known about the new version, and trying again may do.
    Baseline,
    /// The new version failed its test on a copy of the database.
    Preflight,
    /// Its test took longer than [`JobLimits::preflight`].
    PreflightTimeout,
    /// Its migration would take longer than a trial may ([`trial::deadline_for_migration`]: over
    /// 2300 s). With [`JobLimits::DEFAULT`] a migration that long is ended by the test's own limit
    /// first, as [`FailReason::PreflightTimeout`]; this guards a longer limit.
    MigrationTooLong,
    /// The pre-update backup failed.
    Backup,
    /// A command kept the database open.
    Busy,
    /// The rollback snapshot, or the commit after it, failed.
    SnapshotFailed,
}

impl FailReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interrupted => trial::INTERRUPTED,
            Self::Unavailable => "unavailable",
            Self::Unverified => "unverified",
            Self::Storage => "storage",
            Self::Noexec => "noexec",
            Self::Baseline => "baseline",
            Self::Preflight => "preflight",
            Self::PreflightTimeout => "preflight_timeout",
            Self::MigrationTooLong => "migration_too_long",
            Self::Backup => "backup",
            Self::Busy => "busy",
            Self::SnapshotFailed => "snapshot_failed",
        }
    }
}

/// A step that failed: its reason, and what happened for the log.
#[derive(Debug)]
struct Failure {
    reason: FailReason,
    detail: String,
}

impl Failure {
    fn new(reason: FailReason, detail: impl std::fmt::Display) -> Self {
        Self {
            reason,
            detail: detail.to_string(),
        }
    }
}

fn storage(err: impl std::fmt::Display) -> Failure {
    Failure::new(FailReason::Storage, err)
}

/// The release the running process is, when a launcher started it from `updates/`; `None` for the
/// image's binary. A trial starts from it.
fn running_release() -> Option<ReleaseVersion> {
    is_launched(std::env::var_os(ENV_LAUNCHED).as_deref())
        .then(|| ReleaseVersion::parse(version::current()))
        .flatten()
}

/// Whether `launch.json` lets a trial from `from` (the running release) be committed
/// ([`commits_from`]); with no state yet, only for the image's binary and while `updates/` holds no
/// installed release, which the launcher rebuilds a lost state from. The commit checks it again,
/// under the writer.
fn committable(layout: &Layout, from: Option<&ReleaseVersion>) -> io::Result<bool> {
    Ok(match launch_state::read(layout)? {
        Stored::Missing => from.is_none() && !launch_state::awaits_rebuild(layout)?,
        Stored::V1(state) => commits_from(&state, from),
        Stored::NewerFormat(_) | Stored::Corrupt(_) => false,
    })
}

/// Whether a trial from `from` may be written over `state`: no trial pending, `from` the active
/// release (none for the image's binary), and no rollback still waiting to be shown to DMs (a start
/// couldn't write `status.json`, and the next records it): a trial is written without one, so
/// committing over it would lose that record.
fn commits_from(state: &LaunchState, from: Option<&ReleaseVersion>) -> bool {
    state.trial.is_none() && state.rolled_back.is_none() && state.active.as_ref() == from
}

/// Starts installing `requested` (see the module documentation): steps 1 and 2 here, the rest in
/// the background.
pub async fn install(state: &AppState, requested: &ReleaseVersion) -> Result<(), InstallError> {
    let updates = &state.updates;
    if updates.mode() == UpdateCheckMode::Off {
        return Err(InstallError::ChecksOff);
    }
    let data_dir = state.config.data_dir.clone();
    let disk = updates.disk();
    if let Some(reason) = super::install_support(updates.mode(), &updates.source(), &disk).reason {
        return Err(InstallError::NotSupported(reason));
    }
    let mut guard = JobGuard::begin(
        updates,
        &state.admin_downloads,
        requested.clone(),
        running_release(),
    )
    .map_err(|busy| match busy {
        Busy::Installing => InstallError::InProgress,
        Busy::Downloading => InstallError::DownloadInProgress,
    })?;
    // An install ends in a restart, which would cut a recording. None begins while this job runs.
    if state.recorder.recording() {
        return Err(InstallError::Recording);
    }
    // What the commit will want, known now: not only after the job, once the server has stopped.
    let layout = Layout::new(&data_dir);
    let (read, from) = (layout.clone(), guard.from.clone());
    if !tokio::task::spawn_blocking(move || committable(&read, from.as_ref()))
        .await
        .map_err(io::Error::other)??
    {
        return Err(InstallError::RestartNeeded);
    }

    // 1. Check: what GitHub says, the manifest verified in this process (ADR-139).
    let release = match updates.check_for_install().await? {
        Found::Available(release) if release.manifest().version == *requested.as_version() => *release,
        Found::NewerFormat(version) if version == *requested.as_version() => {
            return Err(InstallError::NeedsImage(Blocked::ImageRequired(
                "the release's manifest is of a newer format".to_owned(),
            )));
        }
        _ => return Err(InstallError::Stale(requested.clone())),
    };
    let asset = match manifest::installability(release.verified(), &Host::this()) {
        Ok(asset) => asset.clone(),
        Err(Blocked::NotNewer) => return Err(InstallError::Stale(requested.clone())),
        Err(Blocked::NoAsset) => return Err(InstallError::NoAsset),
        Err(blocked) => return Err(InstallError::NeedsImage(blocked)),
    };

    // 2. Space.
    let measured = updates.clone();
    let storage = tokio::task::spawn_blocking(move || measured.measure_storage())
        .await
        .map_err(io::Error::other)?;
    let required = space::required_free_bytes(asset.size, asset.binary_size, &storage);
    if let Some(free) = disk.free_bytes
        && free < required
    {
        return Err(InstallError::NoSpace { required, free });
    }

    // `launch.json` before anything else in `updates/` (the check's record made both already,
    // unless it couldn't write), then the job is pending.
    let init = layout.clone();
    tokio::task::spawn_blocking(move || launch_state::init(&init))
        .await
        .map_err(io::Error::other)??;
    guard.persist(UpdateJobStep::Download).await?;
    tracing::info!(version = %requested, "installing the update");
    tokio::spawn(run(state.clone(), release, asset, guard));
    Ok(())
}

/// The job, steps 3 to 8, then the hand-over to `serve`; or its failure, recorded.
async fn run(state: AppState, release: SignedRelease, asset: Asset, mut guard: JobGuard) {
    let shutdown = state.shutdown.clone();
    let staged = tokio::select! {
        staged = prepare(&state, &release, &asset, &mut guard) => staged,
        () = shutdown.cancelled() => Err(Failure::new(FailReason::Interrupted, "the server is stopping")),
    };
    match staged {
        Ok(staged) => {
            tracing::info!(version = %guard.version, "the update is ready; the server restarts into it");
            let limits = state.updates.job_limits();
            state.updates.request_restart(Prepared {
                layout: Layout::new(&state.config.data_dir),
                staging: staged.staging,
                deadline_secs: staged.deadline_secs,
                commands: staged.commands,
                writer_wait: limits.writer,
                guard,
            });
        }
        Err(failure) => guard.fail(failure).await,
    }
}

/// What steps 3 to 8 leave for the restart.
struct Staged {
    staging: tempfile::TempDir,
    deadline_secs: u64,
    commands: command_lock::Exclusive,
}

async fn prepare(
    state: &AppState,
    release: &SignedRelease,
    asset: &Asset,
    guard: &mut JobGuard,
) -> Result<Staged, Failure> {
    let layout = Layout::new(&state.config.data_dir);
    let version = guard.version.clone();
    let limits = state.updates.job_limits();
    let source = state.updates.source();

    // 3. Download. What an earlier install of this version left in its place goes first: nothing
    // names it (`committable`), and one that can't be removed fails the install now, while the
    // server serves, not at its commit once the server has stopped. The commit removes it again.
    let target = layout.version_dir(&version);
    let leftover = target.clone();
    tokio::task::spawn_blocking(move || trial::remove_any(&leftover))
        .await
        .map_err(storage)?
        .map_err(|err| storage(format!("{} can't be replaced: {err}", target.display())))?;
    let staging = private_tempdir(&layout::staging_prefix(&version), &layout.updates()).map_err(storage)?;
    let download = staging.path().join(DOWNLOAD_FILE);
    let mut file = tokio::fs::File::create(&download).await.map_err(storage)?;
    let total = asset.size;
    github::download(&source, &release.manifest().tag, asset, &mut file, |done| {
        guard.progress(done, total);
    })
    .await
    .map_err(|err| match err {
        github::DownloadError::Write(err) => storage(err),
        err if err.is_mismatch() => Failure::new(FailReason::Unverified, err),
        err => Failure::new(FailReason::Unavailable, err),
    })?;
    drop(file);

    // 4. Verify.
    guard.step(UpdateJobStep::Verify).await;
    let dir = staging.path().to_owned();
    let unpacked = asset.clone();
    let (manifest, signature) = (
        release.manifest_bytes().to_vec(),
        release.signature_bytes().to_vec(),
    );
    let checked = version.clone();
    tokio::task::spawn_blocking(move || -> Result<(), Failure> {
        unpack(
            &dir.join(DOWNLOAD_FILE),
            &dir.join(layout::BINARY_FILE),
            &unpacked,
        )?;
        write_synced(&dir.join(layout::RELEASE_FILE), &manifest).map_err(storage)?;
        write_synced(&dir.join(layout::SIGNATURE_FILE), &signature).map_err(storage)?;
        layout::sync_dir(&dir).map_err(storage)?;
        // With this version's keys: the launcher checks it with its own before it starts it.
        layout::verify_staged(&dir, &checked, source.roots(), &Host::this())
            .map(drop)
            .map_err(|problem| Failure::new(FailReason::Unverified, problem))
    })
    .await
    .map_err(storage)??;
    tracing::info!(%version, "the update's binary is downloaded and verified");

    // 5. Test.
    guard.step(UpdateJobStep::Test).await;
    let binary = staging.path().join(layout::BINARY_FILE);
    let deadline_secs = test(state, &layout, &binary, &version, limits.preflight).await?;
    tracing::info!(
        %version,
        deadline_secs,
        "the update passed its test on a copy of the database"
    );

    // 6. Backup.
    guard.step(UpdateJobStep::Backup).await;
    backup_before(state).await?;

    // 7. Settle.
    guard.step(UpdateJobStep::Settle).await;
    if tokio::time::timeout(limits.settle, state.map_jobs.wait_idle())
        .await
        .is_err()
    {
        tracing::warn!(
            "map images are still being processed; the restart goes ahead, and they are processed again after it"
        );
    }

    // 8. Restart: no command may have the database open from the snapshot on.
    guard.step(UpdateJobStep::Restart).await;
    let commands = hold_commands_away(&state.config.data_dir, limits.commands).await?;
    Ok(Staged {
        staging,
        deadline_secs,
        commands,
    })
}

/// Unpacks the gzip file `gz` into the new file `out`, which must have exactly `asset`'s binary
/// size and SHA-256 (never reading past one byte more), makes it executable and syncs it; then
/// removes `gz`.
fn unpack(gz: &Path, out: &Path, asset: &Asset) -> Result<(), Failure> {
    let input = File::open(gz).map_err(storage)?;
    let decoder = flate2::read::GzDecoder::new(BufReader::new(input));
    let mut limited = decoder.take(asset.binary_size.saturating_add(1));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o755);
    let mut output = options.open(out).map_err(storage)?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = match limited.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            // Not gzip, or damaged: not what the release signed, whose hash it passed.
            Err(err) => {
                return Err(Failure::new(
                    FailReason::Unverified,
                    format!("the download can't be unpacked: {err}"),
                ));
            }
        };
        hasher.update(&buffer[..read]);
        output.write_all(&buffer[..read]).map_err(storage)?;
        total += read as u64;
    }
    if total > asset.binary_size {
        return Err(Failure::new(
            FailReason::Unverified,
            "the unpacked binary is larger than the release's signed size",
        ));
    }
    if total < asset.binary_size {
        return Err(Failure::new(
            FailReason::Unverified,
            "the unpacked binary is smaller than the release's signed size",
        ));
    }
    let digest: [u8; 32] = hasher.finalize().into();
    if digest != *asset.binary_sha256.as_bytes() {
        return Err(Failure::new(
            FailReason::Unverified,
            "the unpacked binary doesn't match the release's signed SHA-256",
        ));
    }
    // A umask may have taken bits away.
    #[cfg(unix)]
    fs::set_permissions(out, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(storage)?;
    output.sync_all().map_err(storage)?;
    drop(output);
    fs::remove_file(gz).map_err(storage)
}

/// Writes `bytes` to the new file `path` and syncs it.
fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Step 5: the new binary's preflight on a scratch copy of the database, judged against this
/// version's scan of the live one. The trial's deadline, in seconds.
async fn test(
    state: &AppState,
    layout: &Layout,
    binary: &Path,
    version: &ReleaseVersion,
    limit: Duration,
) -> Result<u64, Failure> {
    let baseline = preflight::scan(&state.db).await.map_err(|err| {
        Failure::new(
            FailReason::Baseline,
            format!("this version couldn't read the database to compare: {err}"),
        )
    })?;
    let scratch = private_tempdir(layout::PREFLIGHT_PREFIX, &layout.updates()).map_err(storage)?;
    let copy = scratch.path().join(DATABASE_FILE);
    let target = copy
        .to_str()
        .ok_or_else(|| storage("DATA_DIR's path isn't valid UTF-8"))?;
    sqlx::query("VACUUM INTO ?")
        .bind(target)
        .execute(&state.db.reader)
        .await
        .map_err(|err| storage(format!("the database couldn't be copied for the test: {err}")))?;
    let report = run_preflight(binary, scratch.path(), &copy, version, limit, nice()).await;
    drop(scratch);
    judge(&report?, version, baseline.unreadable)
}

/// A new directory in `parent` named `prefix` and a random part, which on unix only the server's
/// user can enter (0700): the staging directory, which becomes the release's and holds its
/// rollback snapshot, and the preflight's scratch directory hold copies of the database, which
/// SQLite creates readable by everyone the umask lets (0644).
fn private_tempdir(prefix: &str, parent: &Path) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    builder.tempdir_in(parent)
}

/// `nice`, where there is one: the preflight runs through it.
fn nice() -> Option<&'static Path> {
    let nice = Path::new(NICE);
    (cfg!(unix) && nice.is_file()).then_some(nice)
}

/// Starts `binary preflight --database copy` (through `nice` when there is one) and reads its one
/// line, all within `limit`.
async fn run_preflight(
    binary: &Path,
    scratch: &Path,
    copy: &Path,
    version: &ReleaseVersion,
    limit: Duration,
    nice: Option<&Path>,
) -> Result<preflight::Report, Failure> {
    // Dropped at the limit, the child is killed (`nice` execs the binary in its place).
    let output = tokio::time::timeout(limit, preflight_output(binary, scratch, copy, version, nice))
        .await
        .map_err(|_| {
            Failure::new(
                FailReason::PreflightTimeout,
                format!(
                    "the new version's test took longer than {} seconds",
                    limit.as_secs()
                ),
            )
        })??;
    let stderr = String::from_utf8_lossy(&output.stderr_tail).trim().to_owned();
    if output.stdout_overflow {
        return Err(Failure::new(
            FailReason::Preflight,
            format!("the new version's test printed more than {MAX_STDOUT_BYTES} bytes: {stderr}"),
        ));
    }
    let Some(report) = parse_report(&output.stdout) else {
        return Err(Failure::new(
            FailReason::Preflight,
            format!(
                "the new version's test ended ({}) without its one line of result: {stderr}",
                output.status
            ),
        ));
    };
    if !output.status.success() || !report.ok {
        let error = report.error.clone().unwrap_or(stderr);
        return Err(Failure::new(
            FailReason::Preflight,
            format!("the new version's test failed ({}): {error}", output.status),
        ));
    }
    Ok(report)
}

/// What a preflight printed and how it ended: its stdout up to [`MAX_STDOUT_BYTES`] (the rest
/// read and dropped), and the end of its stderr.
struct PreflightOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stdout_overflow: bool,
    stderr_tail: Vec<u8>,
}

/// Runs the preflight once it can start: a start that meets the binary still open for writing in
/// another thread's fork (text busy) is tried again, from the spawn itself or, through `nice`,
/// from `nice` exiting 126 without a word on stdout. A binary that can't be run at all (`EACCES`,
/// `ENOEXEC`, or `nice` exiting 126 every time) means `DATA_DIR` can't hold programs.
async fn preflight_output(
    binary: &Path,
    scratch: &Path,
    copy: &Path,
    version: &ReleaseVersion,
    nice: Option<&Path>,
) -> Result<PreflightOutput, Failure> {
    let noexec = |detail: String| {
        Failure::new(
            FailReason::Noexec,
            format!("{} can't be run: {detail}", binary.display()),
        )
    };
    let mut attempts = 0;
    loop {
        let mut command = preflight_command(binary, scratch, copy, version, nice);
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) if text_busy(&err) && attempts < BUSY_RETRIES => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
            Err(err) if cannot_execute(&err) => return Err(noexec(err.to_string())),
            Err(err) => {
                return Err(Failure::new(
                    FailReason::Preflight,
                    format!("the new version couldn't be started: {err}"),
                ));
            }
        };
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let (stdout, stderr_tail, status) = tokio::join!(
            read_head(stdout, MAX_STDOUT_BYTES),
            read_tail(stderr, STDERR_TAIL_BYTES),
            child.wait()
        );
        let read = |err: io::Error| {
            Failure::new(
                FailReason::Preflight,
                format!("the new version's test couldn't be read: {err}"),
            )
        };
        let ((stdout, stdout_overflow), stderr_tail, status) = (
            stdout.map_err(read)?,
            stderr_tail.map_err(read)?,
            status.map_err(read)?,
        );
        if nice.is_some() && status.code() == Some(EXIT_CANNOT_INVOKE) && stdout.is_empty() {
            if attempts < BUSY_RETRIES {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
            return Err(noexec(String::from_utf8_lossy(&stderr_tail).trim().to_owned()));
        }
        return Ok(PreflightOutput {
            status,
            stdout,
            stdout_overflow,
            stderr_tail,
        });
    }
}

/// The first `cap` bytes `pipe` gives, and whether it gave more (read to its end all the same, so
/// the child never blocks on a full pipe).
async fn read_head(pipe: Option<impl AsyncRead + Unpin>, cap: usize) -> io::Result<(Vec<u8>, bool)> {
    let mut head = Vec::new();
    let mut overflow = false;
    let Some(mut pipe) = pipe else {
        return Ok((head, overflow));
    };
    let mut buffer = vec![0_u8; 8 * 1024];
    loop {
        let read = pipe.read(&mut buffer).await?;
        if read == 0 {
            return Ok((head, overflow));
        }
        let room = cap - head.len();
        head.extend_from_slice(&buffer[..read.min(room)]);
        overflow |= read > room;
    }
}

/// The last `keep` bytes `pipe` gives, read to its end.
async fn read_tail(pipe: Option<impl AsyncRead + Unpin>, keep: usize) -> io::Result<Vec<u8>> {
    let mut tail = Vec::new();
    let Some(mut pipe) = pipe else {
        return Ok(tail);
    };
    let mut buffer = vec![0_u8; 8 * 1024];
    loop {
        let read = pipe.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        tail.extend_from_slice(&buffer[..read]);
        if tail.len() > 2 * keep {
            tail.drain(..tail.len() - keep);
        }
    }
    let start = tail.len().saturating_sub(keep);
    Ok(tail.split_off(start))
}

/// The preflight's command: the server's own environment, as a launcher would start the release
/// (`LOREFORGE_LAUNCHED=1`, no trial), with `DATA_DIR` the scratch directory.
fn preflight_command(
    binary: &Path,
    scratch: &Path,
    copy: &Path,
    version: &ReleaseVersion,
    nice: Option<&Path>,
) -> tokio::process::Command {
    let mut command = match nice {
        Some(nice) => {
            let mut command = tokio::process::Command::new(nice);
            command.args(["-n", "10"]).arg(binary);
            command
        }
        None => tokio::process::Command::new(binary),
    };
    command
        .arg("preflight")
        .arg("--database")
        .arg(copy)
        .env(ENV_LAUNCHED, "1")
        .env("DATA_DIR", scratch)
        .env_remove(ENV_TRIAL)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // As the launcher starts a release in these builds: it reports the version it is installed as.
    #[cfg(feature = "dev-tools")]
    command.env(super::start::ENV_DEV_VERSION, version.to_string());
    #[cfg(not(feature = "dev-tools"))]
    let _ = version;
    command
}

/// The binary can't be executed at all: no permission (a `noexec` mount), or not a program.
fn cannot_execute(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(unix)]
    {
        rustix::io::Errno::from_io_error(err) == Some(rustix::io::Errno::NOEXEC)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn text_busy(err: &io::Error) -> bool {
    #[cfg(unix)]
    {
        rustix::io::Errno::from_io_error(err) == Some(rustix::io::Errno::TXTBSY)
    }
    #[cfg(not(unix))]
    {
        let _ = err;
        false
    }
}

/// The preflight's result: exactly one non-empty line of JSON on stdout.
fn parse_report(stdout: &[u8]) -> Option<preflight::Report> {
    let text = std::str::from_utf8(stdout).ok()?;
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let line = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    serde_json::from_str(line).ok()
}

/// Whether a preflight that passed is good enough: the release's version, no more unreadable rows
/// than `baseline`, and a migration a trial has time for. The trial's deadline, in seconds.
fn judge(report: &preflight::Report, version: &ReleaseVersion, baseline: u64) -> Result<u64, Failure> {
    if report.version != version.to_string() {
        return Err(Failure::new(
            FailReason::Preflight,
            format!(
                "the new binary reports version {}, not {version}",
                report.version.escape_debug()
            ),
        ));
    }
    let (Some(unreadable), Some(elapsed_ms)) = (report.unreadable, report.elapsed_ms) else {
        return Err(Failure::new(
            FailReason::Preflight,
            "the new version's test didn't say what it read and how long it migrated",
        ));
    };
    if unreadable > baseline {
        return Err(Failure::new(
            FailReason::Preflight,
            format!(
                "the new version can't read {unreadable} pages, maps or universes, where this version can't read {baseline}"
            ),
        ));
    }
    let migrate = Duration::from_millis(elapsed_ms);
    trial::deadline_for_migration(migrate).ok_or_else(|| {
        Failure::new(
            FailReason::MigrationTooLong,
            format!(
                "its migration took {} seconds on the copy: a trial couldn't finish it in time, so it comes with an image update",
                migrate.as_secs()
            ),
        )
    })
}

/// Step 6: the pre-update backup, keeping the newest of the last two versions backed up: a try
/// again from this version replaces the backup of the last one, which failed after it, rather
/// than costing the backup from before the update that brought this version.
async fn backup_before(state: &AppState) -> Result<(), Failure> {
    let data_dir = &state.config.data_dir;
    let backups = data_dir.join(backup::BACKUPS_DIR);
    let from = version::current().to_owned();
    let written = backup::write_new_file(&state.db, data_dir, &backups, |made| {
        backup::pre_update_file_name(made, &from)
    })
    .await
    .map_err(|err| Failure::new(FailReason::Backup, err))?;
    tracing::info!(path = %written.display(), "made the backup before the update");
    let pruned = tokio::task::spawn_blocking(move || {
        backup::prune_pre_update(&backups, trial::KEEP_PRE_UPDATE_BACKUPS, Some(&written))
    })
    .await;
    match pruned {
        Ok(Ok(removed)) => {
            for path in removed {
                tracing::info!(path = %path.display(), "removed an older pre-update backup");
            }
        }
        Ok(Err(err)) => tracing::warn!(error = %err, "could not prune the pre-update backups"),
        Err(err) => tracing::warn!(error = %err, "could not prune the pre-update backups"),
    }
    Ok(())
}

/// Takes `.cli.lock` exclusively, waiting up to `wait` while a command has the database open.
async fn hold_commands_away(data_dir: &Path, wait: Duration) -> Result<command_lock::Exclusive, Failure> {
    let deadline = Instant::now() + wait;
    loop {
        match command_lock::try_exclusive(data_dir) {
            Ok(held) => return Ok(held),
            Err(CommandLockError::Held) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(CommandLockError::Held) => {
                return Err(Failure::new(
                    FailReason::Busy,
                    format!(
                        "a command kept the database open for more than {} seconds",
                        wait.as_secs()
                    ),
                ));
            }
            Err(err) => return Err(storage(err)),
        }
    }
}

/// The install's hold on the update service while it runs: its job (its progress for DMs, with
/// the `admin_downloads` permit), and its entry in `status.json` once the job runs in the
/// background. Dropped before it finished, it records the job as `failed` (`interrupted`); once
/// committed, the job and its permit stay until the process execs or ends.
pub(super) struct JobGuard {
    inner: Weak<Inner>,
    /// Its job in the service: ending it never ends a newer install's.
    job: u64,
    layout: Layout,
    version: ReleaseVersion,
    /// The release its trial starts from: the running one, `None` for the image's binary (the
    /// launcher's contract names only installed releases).
    from: Option<ReleaseVersion>,
    started_at: i64,
    /// `status.json` has it pending.
    persisted: bool,
    finished: bool,
}

impl std::fmt::Debug for JobGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobGuard")
            .field("version", &self.version)
            .field("from", &self.from)
            .field("persisted", &self.persisted)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl JobGuard {
    /// Starts the job, with the `admin_downloads` permit; or says who holds that.
    fn begin(
        updates: &Updates,
        downloads: &Arc<Semaphore>,
        version: ReleaseVersion,
        from: Option<ReleaseVersion>,
    ) -> Result<Self, Busy> {
        let started_at = now_ms();
        let job = updates.begin_job(
            downloads,
            UpdateJobView {
                version: version.to_string(),
                step: UpdateJobStep::Check,
                done_bytes: None,
                total_bytes: None,
                started_at,
            },
        )?;
        Ok(Self {
            inner: Arc::downgrade(&updates.inner),
            job,
            layout: updates.inner.layout.clone(),
            version,
            from,
            started_at,
            persisted: false,
            finished: false,
        })
    }

    fn updates(&self) -> Option<Updates> {
        self.inner.upgrade().map(|inner| Updates { inner })
    }

    /// Goes on to `step`, for DMs and in `status.json`.
    async fn persist(&mut self, step: UpdateJobStep) -> io::Result<()> {
        let Some(updates) = self.updates() else {
            return Ok(());
        };
        updates.change_job(self.job, |job| {
            job.step = step;
            job.done_bytes = None;
            job.total_bytes = None;
        });
        let pending = Pending {
            version: self.version.to_string(),
            from: shown_from(),
            step,
            started_at: self.started_at,
        };
        tokio::task::spawn_blocking(move || updates.change_status(|status| status.pending = Some(pending)))
            .await
            .map_err(io::Error::other)??;
        self.persisted = true;
        Ok(())
    }

    /// [`JobGuard::persist`], where failing to write `status.json` only costs the step's record.
    async fn step(&mut self, step: UpdateJobStep) {
        if let Err(err) = self.persist(step).await {
            tracing::warn!(error = %err, "could not record the install's progress");
        }
    }

    /// The download's progress, for DMs.
    fn progress(&self, done: u64, total: u64) {
        if let Some(updates) = self.updates() {
            updates.change_job(self.job, |job| {
                job.done_bytes = Some(done);
                job.total_bytes = Some(total);
            });
        }
    }

    /// Ends the job with `failure`, recorded in `status.json`.
    async fn fail(mut self, failure: Failure) {
        self.finished = true;
        tracing::warn!(
            version = %self.version,
            reason = failure.reason.as_str(),
            detail = %failure.detail,
            "the update was not installed"
        );
        let result = self.result(failure.reason);
        let (updates, layout, job) = (self.updates(), self.layout.clone(), self.job);
        let recorded =
            tokio::task::spawn_blocking(move || record(updates.as_ref(), &layout, job, result)).await;
        if !matches!(recorded, Ok(Ok(()))) {
            tracing::warn!("could not record that the update was not installed");
        }
    }

    /// The job got through: its trial is committed, and the trial settles what `status.json` says
    /// is pending when it confirms (or the launcher when it rolls it back).
    fn committed(mut self) {
        self.finished = true;
    }

    fn result(&self, reason: FailReason) -> LastResult {
        LastResult {
            kind: ResultKind::Failed,
            from: shown_from(),
            to: self.version.to_string(),
            at: now_ms(),
            reason: Some(reason.as_str().to_owned()),
        }
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let updates = self.updates();
        if self.persisted {
            tracing::warn!(version = %self.version, "the install stopped before the restart");
            let result = self.result(FailReason::Interrupted);
            if let Err(err) = record(updates.as_ref(), &self.layout, self.job, result) {
                tracing::warn!(error = %err, "could not record that the update was not installed");
            }
        } else if let Some(updates) = updates {
            updates.end_job(self.job);
        }
    }
}

/// The version an install started from, as DMs see it: the one this process runs, which it knows
/// even as the image's binary.
fn shown_from() -> Option<String> {
    Some(version::current().to_owned())
}

/// Records `result`, settling the pending install, under the service's lock when it is still
/// there; then ends the install's `job`, letting go of its permit.
fn record(updates: Option<&Updates>, layout: &Layout, job: u64, result: LastResult) -> io::Result<()> {
    let recorded = match updates {
        Some(updates) => updates.change_status(|status| status::settle(status, result)),
        None => status::record(layout, result),
    };
    if let Some(updates) = updates {
        updates.end_job(job);
    }
    recorded
}

/// An update downloaded, tested and backed up, with commands kept away from the database: what the
/// job hands to `serve`, which stops serving and then commits it (see the module documentation).
/// Dropped without that, its staging directory goes and the job is recorded as `interrupted`.
#[derive(Debug)]
pub struct Prepared {
    layout: Layout,
    staging: tempfile::TempDir,
    deadline_secs: u64,
    commands: command_lock::Exclusive,
    writer_wait: Duration,
    guard: JobGuard,
}

impl Prepared {
    /// The version it installs.
    pub fn version(&self) -> &ReleaseVersion {
        &self.guard.version
    }

    /// The staging directory, `updates/.staging-<version>-<random>/`.
    pub fn staging(&self) -> &Path {
        self.staging.path()
    }

    /// The `deadlineSecs` its trial gets.
    pub fn deadline_secs(&self) -> u64 {
        self.deadline_secs
    }

    /// Gives up the install without restarting (the server stops instead): recorded as
    /// `interrupted`.
    pub async fn abandon(self) {
        let Self { staging, guard, .. } = self;
        drop(staging);
        guard
            .fail(Failure::new(
                FailReason::Interrupted,
                "the server stopped before it restarted into the update",
            ))
            .await;
    }

    /// Takes the rollback snapshot on the single writer connection, which it holds from then on:
    /// call it once the server has stopped serving and its background work has stopped. On a
    /// failure the install is undone and recorded, the database closed, and the server restarts
    /// into the version that ran. A `stop` asked for meanwhile gives the install up at once
    /// (`interrupted`), while it waits for the writer or takes the snapshot: a `VACUUM INTO` it
    /// stops waiting for may run on until the process ends, into the directory already removed.
    pub async fn snapshot(self, db: &Db, stop: &CancellationToken) -> Result<Snapshotted, Restart> {
        let path = self.staging.path().join(layout::SNAPSHOT_FILE);
        let stopped = || Failure::new(FailReason::Interrupted, STOPPED_BEFORE_THE_COMMIT);
        let held = tokio::select! {
            biased;
            () = stop.cancelled() => Err(stopped()),
            held = hold_writer(db, self.writer_wait) => held.map_err(|why| {
                Failure::new(
                    FailReason::SnapshotFailed,
                    format!("the database's writer connection couldn't be had: {why}"),
                )
            }),
        };
        let mut writer = match held {
            Ok(writer) => writer,
            Err(failure) => return Err(self.abort(db, None, failure).await),
        };
        let taken = tokio::select! {
            biased;
            () = stop.cancelled() => Err(stopped()),
            taken = take_snapshot(&mut writer, &path, self.staging.path()) => taken,
        };
        if let Err(failure) = taken {
            return Err(self.abort(db, Some(writer), failure).await);
        }
        Ok(Snapshotted {
            prepared: self,
            writer,
        })
    }

    /// Undoes the install before its commit point: its snapshot first, then its directory; then
    /// records `failure`, closes the database and says to restart without an update.
    async fn abort(self, db: &Db, writer: Option<PoolConnection<Sqlite>>, failure: Failure) -> Restart {
        let Self { staging, guard, .. } = self;
        let staged = staging.path().to_owned();
        let removed = tokio::task::spawn_blocking(move || {
            let removed = undo(&staged);
            drop(staging);
            removed
        })
        .await;
        if !matches!(removed, Ok(Ok(()))) {
            tracing::error!(
                "the rollback snapshot of the update that was not installed couldn't be removed; the next start removes it"
            );
        }
        guard.fail(failure).await;
        close(db, writer).await;
        Restart::without_update()
    }
}

/// Waits up to `wait` for the single writer connection, whatever the pool's own timeout.
async fn hold_writer(db: &Db, wait: Duration) -> Result<PoolConnection<Sqlite>, String> {
    let acquired = tokio::time::timeout(wait, async {
        loop {
            match db.writer.acquire().await {
                Ok(writer) => return Ok(writer),
                Err(sqlx::Error::PoolTimedOut) => {}
                Err(err) => return Err(err.to_string()),
            }
        }
    })
    .await;
    acquired.unwrap_or_else(|_| {
        Err(format!(
            "it stayed in use for more than {} seconds",
            wait.as_secs_f64()
        ))
    })
}

/// `VACUUM INTO` `path` on `writer`, synced, and checked to be a whole database.
async fn take_snapshot(writer: &mut PoolConnection<Sqlite>, path: &Path, dir: &Path) -> Result<(), Failure> {
    let snapshot_failed = |err: &dyn std::fmt::Display| Failure::new(FailReason::SnapshotFailed, err);
    let target = path
        .to_str()
        .ok_or_else(|| snapshot_failed(&"DATA_DIR's path isn't valid UTF-8"))?;
    sqlx::query("VACUUM INTO ?")
        .bind(target)
        .execute(&mut **writer)
        .await
        .map_err(|err| snapshot_failed(&err))?;
    let (path, dir) = (path.to_owned(), dir.to_owned());
    tokio::task::spawn_blocking(move || -> io::Result<()> {
        File::open(&path)?.sync_all()?;
        layout::sync_dir(&dir)?;
        match layout::check_snapshot(&path)? {
            Snapshot::Sound => Ok(()),
            Snapshot::Absent => Err(io::Error::other("the snapshot isn't there")),
            Snapshot::Broken(why) => Err(io::Error::other(format!("the snapshot is damaged: {why}"))),
        }
    })
    .await
    .map_err(|err| snapshot_failed(&err))?
    .map_err(|err| snapshot_failed(&err))
}

/// Removes the snapshot in `dir`, then `dir`.
fn undo(dir: &Path) -> io::Result<()> {
    trial::remove_any(&dir.join(layout::SNAPSHOT_FILE))?;
    trial::remove_any(dir)?;
    Ok(())
}

/// Closes the database. With `writer` still held, both pools are closed first, so the connection
/// goes with them and nothing writes after it.
async fn close(db: &Db, writer: Option<PoolConnection<Sqlite>>) {
    let reader = db.reader.close();
    let pool = db.writer.close();
    drop(writer);
    if tokio::time::timeout(DB_CLOSE_TIMEOUT, async { tokio::join!(reader, pool) })
        .await
        .is_err()
    {
        tracing::warn!("database connections were still in use at the restart");
    }
}

/// An update whose rollback snapshot is taken, with the writer connection held.
#[derive(Debug)]
pub struct Snapshotted {
    prepared: Prepared,
    writer: PoolConnection<Sqlite>,
}

impl Snapshotted {
    /// Gives up the install before its commit point (the server stops instead): its snapshot
    /// goes first, then its directory; recorded as `interrupted`; the database closed.
    pub async fn abandon(self, db: &Db) {
        let Self { prepared, writer } = self;
        let failure = Failure::new(FailReason::Interrupted, STOPPED_BEFORE_THE_COMMIT);
        drop(prepared.abort(db, Some(writer), failure).await);
    }

    /// Renames the staging directory into place and writes the trial into `launch.json`: the
    /// commit point. Then closes the database with the writer still held. On a failure before the
    /// commit point, the install is undone (the snapshot first) and recorded, and the server
    /// restarts into the version that ran.
    pub async fn commit(self, db: &Db) -> Restart {
        let Self { prepared, writer } = self;
        let Prepared {
            layout,
            staging,
            deadline_secs,
            commands,
            writer_wait: _,
            guard,
        } = prepared;
        let version = guard.version.clone();
        let from = guard.from.clone();
        let committed = tokio::task::spawn_blocking(move || {
            commit_files(&layout, staging, &version, from, deadline_secs, now_ms())
        })
        .await
        .unwrap_or_else(|err| Err(Failure::new(FailReason::SnapshotFailed, err)));
        match committed {
            Ok(()) => {
                let version = guard.version.clone();
                guard.committed();
                tracing::info!(%version, "the update is committed; restarting into it");
                close(db, Some(writer)).await;
                Restart {
                    committed: Some(version),
                    stop: None,
                    _commands: Some(commands),
                }
            }
            Err(failure) => {
                guard.fail(failure).await;
                close(db, Some(writer)).await;
                Restart::without_update()
            }
        }
    }
}

/// Puts the staging directory in place as `updates/<version>` and writes the trial. Undoes both on
/// a failure, the snapshot first.
fn commit_files(
    layout: &Layout,
    staging: tempfile::TempDir,
    version: &ReleaseVersion,
    from: Option<ReleaseVersion>,
    deadline_secs: u64,
    now: i64,
) -> Result<(), Failure> {
    let io = CommitIo {
        sync_dir: &layout::sync_dir,
        write_state: &launch_state::write,
    };
    commit_files_with(layout, staging, version, from, deadline_secs, now, &io)
}

/// The file operations of a commit that can fail after the rename, which a test makes fail.
struct CommitIo<'a> {
    sync_dir: &'a dyn Fn(&Path) -> io::Result<()>,
    write_state: &'a dyn Fn(&Layout, &LaunchState) -> io::Result<()>,
}

/// [`commit_files`], with `io` for syncing `updates/` and writing `launch.json`.
fn commit_files_with(
    layout: &Layout,
    staging: tempfile::TempDir,
    version: &ReleaseVersion,
    from: Option<ReleaseVersion>,
    deadline_secs: u64,
    now: i64,
    io: &CommitIo<'_>,
) -> Result<(), Failure> {
    let failed = |detail: String| Failure::new(FailReason::SnapshotFailed, detail);
    let undone = |dir: &Path, detail: String| {
        if let Err(err) = undo(dir) {
            tracing::error!(error = %err, dir = %dir.display(), "could not remove the update that was not installed");
        }
        failed(detail)
    };
    let previous = match launch_state::read(layout) {
        Ok(Stored::V1(state)) if commits_from(&state, from.as_ref()) => state,
        Ok(other) => {
            return Err(undone(
                staging.path(),
                format!("launch.json changed during the install: {other:?}"),
            ));
        }
        Err(err) => {
            return Err(undone(
                staging.path(),
                format!("launch.json can't be read: {err}"),
            ));
        }
    };
    let target = layout.version_dir(version);
    // What an earlier install of this version left: nothing names it, and nothing ever ran it.
    if let Err(err) = trial::remove_any(&target) {
        return Err(undone(
            staging.path(),
            format!("{} can't be replaced: {err}", target.display()),
        ));
    }
    let staged: PathBuf = staging.keep();
    if let Err(err) = fs::rename(&staged, &target) {
        return Err(undone(
            &staged,
            format!("the update can't be put in place: {err}"),
        ));
    }
    if let Err(err) = (io.sync_dir)(&layout.updates()) {
        return Err(undone(
            &target,
            format!("the update can't be put in place: {err}"),
        ));
    }
    let next = LaunchState {
        active: previous.active.clone(),
        trial: Some(Trial {
            version: version.clone(),
            from,
            attempts: 0,
            deadline_secs,
            started_at: now,
        }),
        rolled_back: None,
    };
    if let Err(err) = (io.write_state)(layout, &next) {
        // The rename over `launch.json` may have happened all the same (only syncing the directory
        // failed): the state goes back first, so no trial is left naming what is removed next.
        if let Err(restored) = (io.write_state)(layout, &previous) {
            tracing::error!(error = %restored, "could not put launch.json back after a failed commit");
        }
        return Err(undone(&target, format!("launch.json can't be written: {err}")));
    }
    Ok(())
}

/// How `serve` ends once it has stopped serving for a ready install ([`finish`]).
#[derive(Debug)]
pub enum Ending {
    /// `main` execs the image's binary ([`Restart`]).
    Restart(Restart),
    /// A stop was asked for meanwhile: the process ends instead.
    Stop,
}

/// Why an install was given up once the restart was under way.
const STOPPED_BEFORE_THE_COMMIT: &str = "the server was asked to stop before the update was committed";

/// What `serve` does with the ready install `prepared` once it has stopped serving for it, its
/// requests drained and its background work stopped: the rollback snapshot and the commit, then a
/// restart. A `stop` asked for meanwhile (SIGTERM, Ctrl+C) wins: before the commit point the
/// install is given up (`interrupted`), also while the snapshot waits for the writer or is taken;
/// after it the process ends instead of restarting ([`Restart::stop_asked`], which `main` asks
/// once the runtime has shut down), the launcher starting the committed trial at the next start.
/// Either way the database is closed.
pub async fn finish(prepared: Prepared, db: &Db, stop: &CancellationToken) -> Ending {
    if stop.is_cancelled() {
        prepared.abandon().await;
        close(db, None).await;
        return Ending::Stop;
    }
    let snapshotted = match prepared.snapshot(db, stop).await {
        Ok(snapshotted) => snapshotted,
        Err(_) if stop.is_cancelled() => return Ending::Stop,
        Err(restart) => return Ending::Restart(restart.unless(stop)),
    };
    if stop.is_cancelled() {
        snapshotted.abandon(db).await;
        return Ending::Stop;
    }
    Ending::Restart(snapshotted.commit(db).await.unless(stop))
}

/// What `serve` hands to `main` when it stops to restart: `main` execs the image's binary, whose
/// launcher starts the trial when one was committed, and the version that ran otherwise; unless a
/// stop was asked for by then ([`Restart::stop_asked`]). Holds `.cli.lock` until that exec
/// releases it.
#[derive(Debug)]
pub struct Restart {
    committed: Option<ReleaseVersion>,
    /// A stop asked for after `serve` last looked: the process ends instead of the exec.
    stop: Option<CancellationToken>,
    _commands: Option<command_lock::Exclusive>,
}

impl Restart {
    /// A restart into the version that ran.
    pub fn without_update() -> Self {
        Self {
            committed: None,
            stop: None,
            _commands: None,
        }
    }

    /// The version whose trial was committed, if the install got that far.
    pub fn committed(&self) -> Option<&ReleaseVersion> {
        self.committed.as_ref()
    }

    /// The restart, unless `stop` is asked for before `main` would exec.
    fn unless(mut self, stop: &CancellationToken) -> Self {
        self.stop = Some(stop.clone());
        self
    }

    /// Whether a stop was asked for (SIGTERM, Ctrl+C) since `serve` handed the restart over: `main`
    /// asks once the runtime has shut down, and ends the process instead of the exec, the launcher
    /// starting a committed trial at the next start. One that comes once the shutdown has ended the
    /// runtime's tasks, the signal listener among them, finds no listener and is lost.
    pub fn stop_asked(&self) -> bool {
        self.stop.as_ref().is_some_and(CancellationToken::is_cancelled)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn report(version: &str, unreadable: Option<u64>, elapsed_ms: Option<u64>) -> preflight::Report {
        preflight::Report {
            ok: true,
            version: version.to_owned(),
            migrations: Some(1),
            unreadable,
            elapsed_ms,
            error: None,
        }
    }

    #[test]
    fn the_preflight_answers_one_line() {
        let line = br#"{"ok":true,"version":"9.9.9","migrations":2,"unreadable":0,"elapsedMs":840}"#;
        let parsed = parse_report(line).unwrap();
        assert_eq!(parsed, report("9.9.9", Some(0), Some(840)).with_migrations(2));
        let mut padded = b"\n".to_vec();
        padded.extend_from_slice(line);
        padded.extend_from_slice(b"\n\n");
        assert_eq!(parse_report(&padded), Some(parsed.clone()));
        // A field a later version adds is ignored.
        let later = br#"{"ok":false,"version":"9.9.9","migrations":null,"unreadable":null,"elapsedMs":null,"error":"no","newer":1}"#;
        assert_eq!(parse_report(later).unwrap().error.as_deref(), Some("no"));
        let mut twice = line.to_vec();
        twice.push(b'\n');
        twice.extend_from_slice(line);
        for bad in [&b""[..], b"\n", b"not json", &twice, b"[]", b"\xff"] {
            assert_eq!(parse_report(bad), None, "{:?}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn a_preflight_passes_with_the_release_s_version_and_no_more_unreadable_rows() {
        let version = ReleaseVersion::parse("9.9.9").unwrap();
        assert_eq!(
            judge(&report("9.9.9", Some(2), Some(0)), &version, 2).unwrap(),
            300
        );
        assert_eq!(
            judge(&report("9.9.9", Some(0), Some(100_000)), &version, 0).unwrap(),
            600
        );
        for (bad, reason) in [
            (report("9.9.8", Some(0), Some(0)), FailReason::Preflight),
            (report("9.9.9", Some(3), Some(0)), FailReason::Preflight),
            (report("9.9.9", None, Some(0)), FailReason::Preflight),
            (report("9.9.9", Some(0), None), FailReason::Preflight),
            (
                report("9.9.9", Some(0), Some(2_400_001)),
                FailReason::MigrationTooLong,
            ),
        ] {
            assert_eq!(judge(&bad, &version, 2).unwrap_err().reason, reason, "{bad:?}");
        }
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn asset(binary: &[u8], size: u64) -> Asset {
        let digest: [u8; 32] = Sha256::digest(binary).into();
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        Asset {
            target: manifest::Target::X86_64LinuxGnu,
            variant: manifest::Variant::Base,
            file: "loreforge.gz".to_owned(),
            size: 1,
            sha256: manifest::Sha256Digest::from_hex(&"00".repeat(32)).unwrap(),
            binary_size: size,
            binary_sha256: manifest::Sha256Digest::from_hex(&hex).unwrap(),
        }
    }

    #[test]
    fn a_download_unpacks_only_into_the_binary_the_release_signed() {
        let binary = b"#!/bin/sh\necho the new release\n".repeat(1000);
        let dir = tempfile::tempdir().unwrap();
        let gz = dir.path().join("loreforge.gz");
        let out = dir.path().join("loreforge");

        fs::write(&gz, gzip(&binary)).unwrap();
        unpack(&gz, &out, &asset(&binary, binary.len() as u64)).unwrap();
        assert_eq!(fs::read(&out).unwrap(), binary);
        assert!(!gz.exists(), "the download goes once it is unpacked");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&out).unwrap().permissions().mode() & 0o777, 0o755);
        }

        let other = b"something else".to_vec();
        let signed_size = binary.len() as u64;
        for (bytes, signed) in [
            // Larger than signed: never read past one byte more (a gzip bomb stops there).
            (
                gzip(&vec![0_u8; 50 * 1024 * 1024]),
                asset(&binary, binary.len() as u64),
            ),
            // Smaller than signed.
            (gzip(&binary[..10]), asset(&binary, binary.len() as u64)),
            // Another binary of the signed size.
            (gzip(&other), asset(&binary, other.len() as u64)),
            // Not gzip at all.
            (binary.clone(), asset(&binary, binary.len() as u64)),
        ] {
            fs::remove_file(&out).ok();
            fs::write(&gz, &bytes).unwrap();
            let failure = unpack(&gz, &out, &signed).unwrap_err();
            assert_eq!(failure.reason, FailReason::Unverified, "{}", failure.detail);
            // Never more is written than one byte past the signed size.
            let written = fs::metadata(&out).map_or(0, |meta| meta.len());
            assert!(written <= signed_size + 1, "{written} bytes");
        }
    }

    #[test]
    fn the_preflight_runs_launched_on_the_copy_with_the_scratch_directory_and_no_trial() {
        let version = ReleaseVersion::parse("9.9.9").unwrap();
        let (binary, scratch, copy) = (
            Path::new("/data/updates/.staging-9.9.9-x/loreforge"),
            Path::new("/data/updates/.preflight-y"),
            Path::new("/data/updates/.preflight-y/loreforge.db"),
        );
        for nice in [None, Some(Path::new(NICE))] {
            let command = preflight_command(binary, scratch, copy, &version, nice);
            let command = command.as_std();
            let args: Vec<&std::ffi::OsStr> = command.get_args().collect();
            let expected: Vec<&std::ffi::OsStr> =
                vec!["preflight".as_ref(), "--database".as_ref(), copy.as_os_str()];
            match nice {
                None => {
                    assert_eq!(command.get_program(), binary.as_os_str());
                    assert_eq!(args, expected);
                }
                Some(nice) => {
                    assert_eq!(command.get_program(), nice.as_os_str());
                    assert_eq!(args[..3], ["-n".as_ref(), "10".as_ref(), binary.as_os_str()]);
                    assert_eq!(args[3..], expected[..]);
                }
            }
            let envs: std::collections::BTreeMap<&std::ffi::OsStr, Option<&std::ffi::OsStr>> =
                command.get_envs().collect();
            assert_eq!(envs[std::ffi::OsStr::new(ENV_LAUNCHED)], Some("1".as_ref()));
            assert_eq!(envs[std::ffi::OsStr::new("DATA_DIR")], Some(scratch.as_os_str()));
            // Removed, so a stray one in the server's environment never reaches it.
            assert_eq!(envs[std::ffi::OsStr::new(ENV_TRIAL)], None);
        }
    }

    #[tokio::test]
    async fn a_preflight_s_output_is_read_only_up_to_its_caps() {
        let printed: Vec<u8> = (0..100_000_u32).map(|n| (n % 251) as u8).collect();
        let (head, overflow) = read_head(Some(&printed[..]), 1000).await.unwrap();
        assert_eq!((head.as_slice(), overflow), (&printed[..1000], true));
        let (head, overflow) = read_head(Some(&printed[..1000]), 1000).await.unwrap();
        assert_eq!((head.len(), overflow), (1000, false));
        let tail = read_tail(Some(&printed[..]), 1000).await.unwrap();
        assert_eq!(tail.as_slice(), &printed[printed.len() - 1000..]);
        let tail = read_tail(Some(&printed[..10]), 1000).await.unwrap();
        assert_eq!(tail.as_slice(), &printed[..10]);
        let none: Option<&[u8]> = None;
        assert_eq!(read_head(none, 10).await.unwrap(), (Vec::new(), false));
    }

    /// A script at `path`, executable.
    #[cfg(unix)]
    fn script_at(path: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// `nice` exiting 126 may be a binary still open for writing in another thread's fork, for a
    /// moment: tried again. Every time, it can't run programs from there at all.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_nice_that_could_not_start_the_binary_is_tried_again_before_it_counts_as_noexec() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("loreforge");
        script_at(
            &binary,
            "#!/bin/sh\necho '{\"ok\":true,\"version\":\"9.9.9\",\"migrations\":0,\"unreadable\":0,\"elapsedMs\":1}'\n",
        );
        let once = dir.path().join("busy-once");
        let nice = dir.path().join("nice");
        script_at(
            &nice,
            &format!(
                "#!/bin/sh\nif [ ! -e '{}' ]; then : > '{}'; echo 'nice: Text file busy' >&2; exit 126; fi\nshift 2\nexec \"$@\"\n",
                once.display(),
                once.display()
            ),
        );
        let version = ReleaseVersion::parse("9.9.9").unwrap();
        let copy = dir.path().join("copy.db");
        let limit = Duration::from_secs(30);
        let report = run_preflight(&binary, dir.path(), &copy, &version, limit, Some(&nice))
            .await
            .unwrap();
        assert_eq!(report.version, "9.9.9");
        assert!(once.exists());

        let never = dir.path().join("never");
        script_at(
            &never,
            "#!/bin/sh\necho 'nice: Permission denied' >&2\nexit 126\n",
        );
        let failure = run_preflight(&binary, dir.path(), &copy, &version, limit, Some(&never))
            .await
            .unwrap_err();
        assert_eq!(failure.reason, FailReason::Noexec, "{}", failure.detail);
        assert!(failure.detail.contains("Permission denied"), "{}", failure.detail);
        // A release that ran and printed its line is judged by it, whatever its exit code.
        script_at(
            &binary,
            "#!/bin/sh\necho '{\"ok\":false,\"version\":\"9.9.9\",\"error\":\"no\"}'\nexit 126\n",
        );
        let failure = run_preflight(&binary, dir.path(), &copy, &version, limit, Some(&nice))
            .await
            .unwrap_err();
        assert_eq!(failure.reason, FailReason::Preflight, "{}", failure.detail);
    }

    /// A data directory with `updates/` and its state, and a staging directory with a snapshot.
    fn staged() -> (tempfile::TempDir, Layout, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path());
        launch_state::init(&layout).unwrap();
        let version = ReleaseVersion::parse("9.9.9").unwrap();
        let staging = tempfile::Builder::new()
            .prefix(&layout::staging_prefix(&version))
            .tempdir_in(layout.updates())
            .unwrap();
        fs::write(staging.path().join(layout::BINARY_FILE), b"binary").unwrap();
        fs::write(staging.path().join(layout::SNAPSHOT_FILE), b"snapshot").unwrap();
        (dir, layout, staging)
    }

    fn launch(layout: &Layout) -> LaunchState {
        match launch_state::read(layout).unwrap() {
            Stored::V1(state) => state,
            other => panic!("{other:?}"),
        }
    }

    fn entries(layout: &Layout) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(layout.updates())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_commit_puts_the_release_in_place_and_then_writes_the_trial() {
        let (_dir, layout, staging) = staged();
        let version = ReleaseVersion::parse("9.9.9").unwrap();
        commit_files(&layout, staging, &version, None, 303, 7).unwrap();
        assert_eq!(entries(&layout), ["9.9.9", "launch.json"]);
        assert!(layout.snapshot(&version).is_file());
        let state = launch(&layout);
        assert_eq!(state.active, None);
        let trial = state.trial.unwrap();
        assert_eq!(
            (
                trial.version,
                trial.from,
                trial.attempts,
                trial.deadline_secs,
                trial.started_at
            ),
            (version, None, 0, 303, 7)
        );
    }

    #[test]
    fn a_commit_that_fails_after_the_rename_takes_the_release_away_again() {
        let version = ReleaseVersion::parse("9.9.9").unwrap();
        let fail = |_: &Path| -> io::Result<()> { Err(io::Error::other("the disk went away")) };

        // Syncing `updates/` fails: the release goes, snapshot first, and the state stays.
        let (_dir, layout, staging) = staged();
        let io = CommitIo {
            sync_dir: &fail,
            write_state: &launch_state::write,
        };
        let failure = commit_files_with(&layout, staging, &version, None, 303, 7, &io).unwrap_err();
        assert_eq!(failure.reason, FailReason::SnapshotFailed);
        assert_eq!(entries(&layout), ["launch.json"]);
        assert_eq!(launch(&layout), LaunchState::default());

        // Writing the trial fails after its rename landed (only the sync failed): the state goes
        // back before the release is removed, so no trial names a missing release.
        let (_dir, layout, staging) = staged();
        let calls = std::cell::Cell::new(0);
        let target = layout.version_dir(&version);
        let write = |layout: &Layout, state: &LaunchState| -> io::Result<()> {
            calls.set(calls.get() + 1);
            launch_state::write(layout, state)?;
            if calls.get() == 1 {
                assert!(state.trial.is_some());
                return Err(io::Error::other("the directory couldn't be synced"));
            }
            // Put back while the release is still there.
            assert!(state.trial.is_none() && target.is_dir());
            Ok(())
        };
        let io = CommitIo {
            sync_dir: &layout::sync_dir,
            write_state: &write,
        };
        let failure = commit_files_with(&layout, staging, &version, None, 303, 7, &io).unwrap_err();
        assert_eq!(failure.reason, FailReason::SnapshotFailed);
        assert_eq!(calls.get(), 2);
        assert_eq!(launch(&layout), LaunchState::default());
        assert_eq!(entries(&layout), ["launch.json"]);

        // A state that changed meanwhile is never committed over.
        let (_dir, layout, staging) = staged();
        let changed = LaunchState {
            active: Some(ReleaseVersion::parse("0.0.1").unwrap()),
            ..LaunchState::default()
        };
        launch_state::write(&layout, &changed).unwrap();
        let failure = commit_files(&layout, staging, &version, None, 303, 7).unwrap_err();
        assert_eq!(failure.reason, FailReason::SnapshotFailed);
        assert_eq!(
            (launch(&layout), entries(&layout)),
            (changed, vec!["launch.json".to_owned()])
        );
    }

    #[test]
    fn every_reason_has_its_own_code() {
        let reasons = [
            FailReason::Interrupted,
            FailReason::Unavailable,
            FailReason::Unverified,
            FailReason::Storage,
            FailReason::Noexec,
            FailReason::Baseline,
            FailReason::Preflight,
            FailReason::PreflightTimeout,
            FailReason::MigrationTooLong,
            FailReason::Backup,
            FailReason::Busy,
            FailReason::SnapshotFailed,
        ];
        let codes: std::collections::BTreeSet<&str> = reasons.iter().map(|reason| reason.as_str()).collect();
        assert_eq!(codes.len(), reasons.len());
        assert_eq!(FailReason::Interrupted.as_str(), "interrupted");
    }

    impl preflight::Report {
        fn with_migrations(mut self, migrations: u64) -> Self {
            self.migrations = Some(migrations);
            self
        }
    }
}
