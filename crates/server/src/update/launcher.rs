//! The update launcher (ADR-141): which binary runs a command, and the file operations that get
//! there.
//!
//! The image binary runs it first, for every command, before the configuration is read or logging
//! starts. It reads only `DATA_DIR/updates` and never opens the database. Since an image's launcher
//! starts every newer version installed in the app, its rules, `launch.json` format 1
//! ([`super::launch_state`]), the directory layout ([`super::layout`]) and the environment it hands
//! down ([`ENV_LAUNCHED`] and friends) are a frozen contract: the launcher only changes with an
//! image update.
//!
//! - [`Mode::from_args`] and [`is_launched`] read the invocation.
//! - [`observe`] reads `DATA_DIR/updates` and checks each installed release that could be started.
//! - [`decide`] is pure: from those [`Inputs`] it makes a [`Plan`], the file operations to carry out
//!   ([`Effect`]) and what to do then ([`Then`]).
//! - [`apply`] carries out the effects, each one durable before the next starts.
//!
//! **R2, the lock.** For `serve`, the caller holds `DATA_DIR/.serve.lock` before it observes
//! anything and keeps it while the plan runs, so no server uses the data directory meanwhile. It
//! hands that lock to the server when the plan says [`Then::RunSelf`]; on [`Then::Exec`] the exec
//! releases it (the file is close-on-exec) and the version started takes it again. Other commands
//! take no lock and get no effects.
//!
//! # Rules
//! - **R0.** `healthcheck`, `openapi`, `kinds-meta` and `preflight`, and anything started by a
//!   launcher (`LOREFORGE_LAUNCHED=1`), run this binary. So does everything when there is no
//!   `updates/` directory.
//! - `updates/` that is a link or a file, or can't be read, refuses every command; so does a
//!   `launch.json` of a newer format ("pull the current image").
//! - **R1, other commands** (`backup`, `reindex`, `create-user`, `--version`, …): refused while a
//!   trial is pending ([`UPDATE_IN_PROGRESS`], or why `serve` can't settle it either, when it
//!   refuses); otherwise as R5, without effects.
//! - **R3, a missing or corrupt `launch.json`** is rebuilt from the directories (and written, for
//!   `serve`): a directory holding a snapshot means a trial was pending, with its attempts used up;
//!   otherwise the one verified release above the image's version is the active one. With several,
//!   none is (one may be an install cut short that nothing tested), the image's version runs, and
//!   nothing is written: once the operator removed the ones not wanted, the next start rebuilds.
//!   A snapshot beside no state can only mean a trial because an install writes `launch.json`
//!   before it puts anything else in `updates/` ([`launch_state::init`]), and removes its snapshot
//!   again when its commit fails.
//! - **R4, `serve` with a trial T pending:**
//!   - **c.** its attempts used up ([`MAX_ATTEMPTS`]) → roll back (`did_not_start`, `exec_failed`
//!     when this process just failed to exec T, or the reason a rollback already under way
//!     recorded);
//!   - **a.** else the image's version is at least T → if T ran (an attempt is counted), roll back
//!     (`did_not_start`): the snapshot is the database no unconfirmed code touched, and the image
//!     migrates it as it would have; else drop the trial and its snapshot, which is the database;
//!   - **b.** else T doesn't verify, or it never ran and has no sound snapshot (started, it could
//!     never be rolled back) → roll back (`unverified`); but a T that never ran and can't be read
//!     just now (an I/O error, not a mismatch) → refuse and change nothing: nothing is lost by
//!     waiting, and the next start reads it again;
//!   - **e.** else this process just failed to exec T → roll back (`exec_failed`);
//!   - **d.** else count the attempt, then exec T as a trial.
//! - **Rollback** of T, after which R5 runs on the restored state:
//!   1. if T never ran, its snapshot is still the database: remove the snapshot (before the record
//!      below counts the attempts up), and restore nothing. If T ran and its snapshot is damaged
//!      ([`layout::snapshot_problem`]) while no rollback is under way, the database is T's with its
//!      journal: an image of version T or newer runs it as it is, so T is set aside first (with the
//!      damaged snapshot) and nothing is restored; under an older image, or once a rollback is
//!      under way, refuse and change nothing, naming the ways back;
//!   2. record the rollback in `launch.json` with the attempts used up, so every later start
//!      finishes it whatever it finds (unless that is recorded already);
//!   3. if T ran and its sound snapshot is there: remove `loreforge.db-wal`, `-shm` and
//!      `-journal`, then rename the snapshot over `loreforge.db` (across file systems: copy it
//!      beside the database, rename the copy over it, then remove the snapshot);
//!   4. set T's directory aside as `.failed-T` (one rename: removing it would leave a directory
//!      half removed under a release's name when cut short); the server started next removes it;
//!   5. write the state without the trial, `active` back to the version T started from.
//! - **R5, the active release A** (with no trial pending, `serve` first removes snapshots left in
//!   any directory, so a snapshot always means a trial):
//!   - none, or the image's version is at least A → run this binary;
//!   - A verifies (and its exec didn't just fail) → exec A;
//!   - else say why, and run this binary.
//!
//! A rollback happens only while a trial is pending, and nothing but the trial writes to the
//! database from the snapshot on: the trial confirms before it serves anything, commands started
//! meanwhile are refused (R1), any other server refuses to start
//! ([`super::trial::ensure_no_trial`]), and a command that started earlier refuses once it holds
//! `DATA_DIR/.cli.lock`, which a restore takes exclusively ([`super::command_lock`]).

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use super::keys::TrustRoots;
use super::launch_state::{self, LaunchState, RollbackReason, RolledBack, Stored, Trial};
use super::layout::{
    self, DirProblem, LAUNCH_FILE, Layout, ReleaseVersion, SNAPSHOT_FILE, Snapshot, UPDATES_DIR,
    VerifiedBinary,
};
use super::manifest::Host;
use crate::backup::BACKUPS_DIR;
use crate::cli::{Cli, Command};
use crate::config::DATABASE_FILE;

/// How often the launcher starts a trial before it rolls it back.
pub const MAX_ATTEMPTS: u32 = 2;
/// Set to `1` for a program a launcher started: it runs itself, whatever the command.
pub const ENV_LAUNCHED: &str = "LOREFORGE_LAUNCHED";
/// The launcher that started this program: what it starts again to restart.
pub const ENV_LAUNCHER: &str = "LOREFORGE_LAUNCHER";
/// The format of the launcher that started this program ([`crate::version::LAUNCHER_FORMAT`]).
pub const ENV_LAUNCHER_FORMAT: &str = "LOREFORGE_LAUNCHER_FORMAT";
/// Set to the version on trial when the launcher starts a trial.
pub const ENV_TRIAL: &str = "LOREFORGE_TRIAL";
/// The commands that never start an installed release: the container health check, the code
/// generators, and the preflight a release runs on a copy of the database.
pub const EXEMPT_COMMANDS: [&str; 4] = ["healthcheck", "openapi", "kinds-meta", "preflight"];
/// Why a command other than `serve` is refused while a trial is pending.
pub const UPDATE_IN_PROGRESS: &str = "An update is being installed. Try again in a minute.";
/// The deadline of a trial rebuilt from the directories. It is never started: its attempts are used
/// up.
const REBUILT_DEADLINE_SECS: u64 = 300;

/// What kind of command the launcher runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `serve`, also when no command is given.
    Serve,
    /// One of [`EXEMPT_COMMANDS`].
    Exempt,
    /// Anything else, `--help` and `--version` included.
    Cli,
}

impl Mode {
    /// The mode of the arguments after the program's name: one of [`EXEMPT_COMMANDS`] first is
    /// [`Mode::Exempt`]; otherwise this binary's own parser decides, so whatever runs the server
    /// here is [`Mode::Serve`] (no command, `serve`, also with a `--`). Anything else is
    /// [`Mode::Cli`]: other commands, `--help`, `--version`, `serve --help`, and arguments this
    /// binary can't parse, which a newer version may know.
    pub fn from_args<S: AsRef<OsStr>>(args: &[S]) -> Self {
        if let Some(first) = args.first().and_then(|first| first.as_ref().to_str())
            && EXEMPT_COMMANDS.contains(&first)
        {
            return Self::Exempt;
        }
        let argv = std::iter::once(OsStr::new("loreforge")).chain(args.iter().map(AsRef::as_ref));
        match <Cli as clap::Parser>::try_parse_from(argv) {
            Ok(Cli {
                command: None | Some(Command::Serve),
            }) => Self::Serve,
            Ok(_) | Err(_) => Self::Cli,
        }
    }
}

/// Whether [`ENV_LAUNCHED`], with this value, says a launcher started this program: only exactly
/// `1` does.
pub fn is_launched(value: Option<&OsStr>) -> bool {
    value.is_some_and(|value| value == "1")
}

/// True when the launcher runs this binary without looking at `DATA_DIR` (R0).
pub fn bypasses(mode: Mode, launched: bool) -> bool {
    launched || mode == Mode::Exempt
}

/// A version-named entry of `updates/` and whether it can be started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub version: ReleaseVersion,
    /// [`layout::verify_installed`]; [`DirProblem::NotChecked`] for versions at or below the
    /// image's, which never run.
    pub check: Result<(), DirProblem>,
    /// Its database snapshot (`rollback.db`).
    pub snapshot: Snapshot,
}

/// What `DATA_DIR/updates` holds.
// Read once per start: the size of the variant with the state doesn't matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Disk {
    Absent,
    /// A link or a file in its place, or something that can't be read.
    Unusable(String),
    Present {
        state: Stored,
        /// Oldest first.
        installed: Vec<Installed>,
    },
}

/// Everything [`decide`] decides from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inputs {
    pub mode: Mode,
    /// [`is_launched`].
    pub launched: bool,
    /// The image binary's version.
    pub image: ReleaseVersion,
    pub disk: Disk,
    /// The version whose exec this process just tried, and failed.
    pub failed_exec: Option<ReleaseVersion>,
    /// Unix ms, for the rollback record.
    pub now_ms: i64,
}

/// What the launcher does: the effects, in order, then [`Then`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub effects: Vec<Effect>,
    pub then: Then,
    /// What an operator should read (on stderr: logging hasn't started).
    pub notes: Vec<String>,
}

/// What the launcher does once the effects are done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Then {
    /// Run this binary's own command.
    RunSelf,
    /// Exec the binary installed for `version`, with the same arguments; as a trial when `trial`.
    Exec { version: ReleaseVersion, trial: bool },
    /// Run nothing, and exit with this message.
    Refuse(String),
}

/// One file operation. Each is idempotent, durable once [`apply`] returns from it, and touches
/// only `DATA_DIR/updates`, or `loreforge.db`, its `-wal`, `-shm` and `-journal` files and the
/// copy [`Effect::RestoreSnapshot`] may make beside it in `DATA_DIR`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Replace `updates/launch.json` atomically.
    WriteLaunch(LaunchState),
    /// Remove `updates/<version>/rollback.db`.
    RemoveSnapshot(ReleaseVersion),
    /// Remove `loreforge.db-wal`, `loreforge.db-shm` and `loreforge.db-journal`. Always right
    /// before [`Effect::RestoreSnapshot`]: SQLite ties neither a write-ahead log nor a rollback
    /// journal to its database file, and would replay one left by the database it replaces into
    /// the restored one.
    RemoveJournal,
    /// Rename `updates/<version>/rollback.db` over `loreforge.db`. Refused while a `-wal`, `-shm`
    /// or `-journal` file is there. When `updates/` is on another file system than `DATA_DIR`,
    /// which a rename can't cross, the snapshot is copied to `.loreforge.db.restoring` beside the
    /// database instead, that copy renamed over it, and then the snapshot removed.
    RestoreSnapshot(ReleaseVersion),
    /// Set `updates/<version>` aside as `updates/.failed-<version>` (replacing an older one); a link
    /// or file of that name is removed.
    Discard(ReleaseVersion),
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WriteLaunch(_) => write!(f, "write {UPDATES_DIR}/{LAUNCH_FILE}"),
            Self::RemoveSnapshot(version) => {
                write!(f, "remove {UPDATES_DIR}/{version}/{SNAPSHOT_FILE}")
            }
            Self::RemoveJournal => write!(
                f,
                "remove {DATABASE_FILE}-wal, {DATABASE_FILE}-shm and {DATABASE_FILE}-journal"
            ),
            Self::RestoreSnapshot(version) => {
                write!(
                    f,
                    "restore {DATABASE_FILE} from {UPDATES_DIR}/{version}/{SNAPSHOT_FILE}"
                )
            }
            Self::Discard(version) => write!(
                f,
                "set {UPDATES_DIR}/{version} aside as {UPDATES_DIR}/{}",
                layout::failed_name(version)
            ),
        }
    }
}

/// Reads `DATA_DIR/updates` for [`decide`]: the state and every version-named entry, each checked
/// ([`layout::verify_installed`]) when it is newer than `image`.
pub fn observe(layout: &Layout, image: &ReleaseVersion, roots: &TrustRoots, host: &Host) -> Disk {
    observe_binaries(layout, image, roots, host).0
}

/// The binaries [`observe_binaries`] verified, open as they were hashed.
pub type Binaries = BTreeMap<ReleaseVersion, VerifiedBinary>;

/// [`observe`], with the binary of each release that verified kept open as it was hashed: the
/// launcher execs that file ([`VerifiedBinary`]).
pub fn observe_binaries(
    layout: &Layout,
    image: &ReleaseVersion,
    roots: &TrustRoots,
    host: &Host,
) -> (Disk, Binaries) {
    let mut binaries = Binaries::new();
    let found = match layout::scan(layout) {
        Ok(None) => return (Disk::Absent, binaries),
        Ok(Some(found)) => found,
        Err(err) => return (Disk::Unusable(err.to_string()), binaries),
    };
    let state = match launch_state::read(layout) {
        Ok(state) => state,
        Err(err) => {
            return (
                Disk::Unusable(format!("its {LAUNCH_FILE} can't be read: {err}")),
                binaries,
            );
        }
    };
    let installed = found
        .into_iter()
        .map(|found| {
            let check = if found.version <= *image {
                Err(DirProblem::NotChecked)
            } else {
                layout::verify_release(layout, &found.version, roots, host).map(|(_, binary)| {
                    binaries.insert(found.version.clone(), binary);
                })
            };
            Installed {
                version: found.version,
                check,
                snapshot: found.snapshot,
            }
        })
        .collect();
    (Disk::Present { state, installed }, binaries)
}

/// The launcher's rules (see the module documentation). Pure: the same inputs always give the same
/// plan, and only `serve` gets effects.
pub fn decide(inputs: &Inputs) -> Plan {
    if bypasses(inputs.mode, inputs.launched) {
        return Plan::then(Then::RunSelf);
    }
    let (stored, installed) = match &inputs.disk {
        Disk::Absent => return Plan::then(Then::RunSelf),
        Disk::Unusable(reason) => {
            return Plan::then(Then::Refuse(format!(
                "the installed updates in DATA_DIR/{UPDATES_DIR} can't be used: {reason}. It must be a \
                 directory this user can read and write."
            )));
        }
        Disk::Present { state, installed } => (state, installed.as_slice()),
    };
    let mut planner = Planner {
        inputs,
        installed,
        effects: Vec::new(),
        notes: Vec::new(),
        refusal: None,
    };
    let state = match stored {
        Stored::NewerFormat(format) => {
            return Plan::then(Then::Refuse(format!(
                "DATA_DIR/{UPDATES_DIR}/{LAUNCH_FILE} was written by a newer launcher (format {format}): \
                 pull the current image"
            )));
        }
        Stored::V1(state) => state.clone(),
        Stored::Missing | Stored::Corrupt(_) => planner.rebuild(stored),
    };
    match inputs.mode {
        Mode::Serve => planner.serve(state),
        Mode::Cli | Mode::Exempt => planner.cli(&state),
    }
}

impl Plan {
    fn then(then: Then) -> Self {
        Self {
            effects: Vec::new(),
            then,
            notes: Vec::new(),
        }
    }
}

struct Planner<'a> {
    inputs: &'a Inputs,
    installed: &'a [Installed],
    effects: Vec<Effect>,
    notes: Vec<String>,
    /// Set when the plan can't go on: it then refuses, with no effects.
    refusal: Option<String>,
}

impl Planner<'_> {
    /// R3: the state the directories imply, written for `serve` once it names what is active.
    fn rebuild(&mut self, stored: &Stored) -> LaunchState {
        let (image, installed) = (&self.inputs.image, self.installed);
        let verified_below = |limit: Option<&ReleaseVersion>| -> Vec<ReleaseVersion> {
            installed
                .iter()
                .filter(|dir| {
                    dir.check.is_ok()
                        && dir.version > *image
                        && limit.is_none_or(|limit| dir.version < *limit)
                })
                .map(|dir| dir.version.clone())
                .collect()
        };
        let on_trial = installed
            .iter()
            .filter(|dir| dir.snapshot.is_present())
            .map(|dir| dir.version.clone())
            .max();
        // Several verified releases and nothing to tell which is active: nothing is written, so
        // once the operator has removed the ones not wanted, the next start rebuilds the state
        // from the one left (a state written with none active would never be rebuilt again).
        let mut undecided = false;
        let state = match on_trial {
            Some(version) => {
                let from = verified_below(Some(&version)).into_iter().max();
                LaunchState {
                    active: from.clone(),
                    trial: Some(Trial {
                        version,
                        from,
                        attempts: MAX_ATTEMPTS,
                        deadline_secs: REBUILT_DEADLINE_SECS,
                        started_at: self.inputs.now_ms,
                    }),
                    rolled_back: None,
                }
            }
            // Only one candidate can be told to be the active release: with several, one may be
            // an install cut short that nothing tested, so none is started.
            None => {
                let verified = verified_below(None);
                if verified.len() > 1 {
                    undecided = true;
                    let names: Vec<String> = verified.iter().map(ToString::to_string).collect();
                    self.note(format!(
                        "the installed updates {} all verify, and nothing says which of them is active, \
                         so the image's version {image} runs: remove the ones not wanted from \
                         DATA_DIR/{UPDATES_DIR}, and the next start takes the one left",
                        names.join(", ")
                    ));
                }
                LaunchState {
                    active: match verified.as_slice() {
                        [only] => Some(only.clone()),
                        _ => None,
                    },
                    trial: None,
                    rolled_back: None,
                }
            }
        };
        match stored {
            Stored::Corrupt(problem) => self.note(format!(
                "{UPDATES_DIR}/{LAUNCH_FILE} can't be read ({problem}), so it was rebuilt from the \
                 installed updates"
            )),
            _ if state != LaunchState::default() => self.note(format!(
                "{UPDATES_DIR}/{LAUNCH_FILE} is missing, so it was rebuilt from the installed updates"
            )),
            _ => {}
        }
        if self.inputs.mode == Mode::Serve && !undecided {
            self.push(Effect::WriteLaunch(state.clone()));
        }
        state
    }

    /// R1.
    fn cli(mut self, state: &LaunchState) -> Plan {
        if state.trial.is_some() {
            // The next server start settles the trial; when it can't, the command says why.
            let serve = decide(&Inputs {
                mode: Mode::Serve,
                ..self.inputs.clone()
            });
            let message = match serve.then {
                Then::Refuse(message) => message,
                Then::RunSelf | Then::Exec { .. } => UPDATE_IN_PROGRESS.to_owned(),
            };
            return self.finish(Then::Refuse(message));
        }
        let then = self.active(state.active.as_ref());
        self.finish(then)
    }

    /// R4 and R5.
    fn serve(mut self, mut state: LaunchState) -> Plan {
        let mut settled = None;
        if let Some(trial) = state.trial.clone() {
            if let Some(then) = self.trial(&mut state, &trial) {
                return self.finish(then);
            }
            settled = Some(trial.version);
        }
        // No trial is pending any more, so a snapshot left anywhere else is stale.
        let stale: Vec<ReleaseVersion> = self
            .installed
            .iter()
            .filter(|dir| dir.snapshot.is_present() && Some(&dir.version) != settled.as_ref())
            .map(|dir| dir.version.clone())
            .collect();
        for version in stale {
            self.push(Effect::RemoveSnapshot(version));
        }
        let then = self.active(state.active.as_ref());
        self.finish(then)
    }

    /// R4: the trial pending. `Some` when it is started; otherwise it has been settled into `state`.
    fn trial(&mut self, state: &mut LaunchState, trial: &Trial) -> Option<Then> {
        let inputs = self.inputs;
        let version = &trial.version;
        let exec_failed = inputs.failed_exec.as_ref() == Some(version);
        if trial.attempts >= MAX_ATTEMPTS {
            let started = state.rollback_under_way().cloned();
            let reason = match &started {
                Some(record) => record.reason,
                None if exec_failed => RollbackReason::ExecFailed,
                None => RollbackReason::DidNotStart,
            };
            self.rollback(state, trial, reason, started);
            return None;
        }
        if *version <= inputs.image {
            if trial.attempts > 0 {
                // It ran on the database and never confirmed: the snapshot is the database no
                // unconfirmed code touched, and the image migrates it as it would have.
                self.note(format!(
                    "the image's version {} is not older than the update {version} on trial, which \
                     ran without confirming, so its snapshot is restored for the image's version",
                    inputs.image
                ));
                self.rollback(state, trial, RollbackReason::DidNotStart, None);
                return None;
            }
            if self.snapshot(version).is_present() {
                self.push(Effect::RemoveSnapshot(version.clone()));
            }
            *state = LaunchState {
                active: None,
                trial: None,
                rolled_back: state.rolled_back.take(),
            };
            self.push(Effect::WriteLaunch(state.clone()));
            self.note(format!(
                "the image's version {} is not older than the update {version} on trial, so the image's \
                 version runs instead",
                inputs.image
            ));
            return None;
        }
        if let Err(problem) = self.check(version) {
            if trial.attempts == 0 && !problem.is_lasting() {
                // Nothing ran: waiting loses nothing, and a file that can't be read just now may
                // well read at the next start.
                self.refuse(format!(
                    "the update {version} on trial can't be read just now ({problem}), so nothing \
                     was changed: the next start tries again. Should this last, remove \
                     DATA_DIR/{UPDATES_DIR}/{version} to give the update up"
                ));
                return None;
            }
            self.note(format!(
                "the update {version} on trial can't be started: {problem}"
            ));
            self.rollback(state, trial, RollbackReason::Unverified, None);
            return None;
        }
        if trial.attempts == 0 && !matches!(self.snapshot(version), Snapshot::Sound) {
            // Started, it could never be rolled back.
            self.note(format!(
                "the update {version} on trial can't be started: it has no sound database snapshot \
                 to roll back to"
            ));
            self.rollback(state, trial, RollbackReason::Unverified, None);
            return None;
        }
        if exec_failed {
            self.rollback(state, trial, RollbackReason::ExecFailed, None);
            return None;
        }
        let attempt = trial.attempts + 1;
        state.trial = Some(Trial {
            attempts: attempt,
            ..trial.clone()
        });
        self.push(Effect::WriteLaunch(state.clone()));
        self.note(format!(
            "starting the update {version} on trial (attempt {attempt} of {MAX_ATTEMPTS})"
        ));
        Some(Then::Exec {
            version: version.clone(),
            trial: true,
        })
    }

    /// Rolls the trial back into `state`. `started` is the record of a rollback already under way.
    ///
    /// A trial with no attempt counted never ran, so the database is still its snapshot: that
    /// snapshot is removed first instead of restored (before the record, which counts the attempts
    /// up). One that ran has its snapshot restored. When that snapshot is broken, an image of the
    /// trial's version or newer runs the trial's database as it is, unless a rollback is under way
    /// (its journal may be gone); otherwise nothing is done at all, and the plan refuses.
    fn rollback(
        &mut self,
        state: &mut LaunchState,
        trial: &Trial,
        reason: RollbackReason,
        started: Option<RolledBack>,
    ) {
        let version = &trial.version;
        let ran = trial.attempts > 0;
        let snapshot = self.snapshot(version).clone();
        let installed = self.installed.iter().any(|dir| dir.version == *version);
        // T's directory is set aside before the rollback is recorded, not after the restore.
        let mut set_aside = false;
        if ran && let Snapshot::Broken(problem) = &snapshot {
            if started.is_some() || *version > self.inputs.image {
                let refusal = damaged_snapshot(trial, problem, started.is_none());
                self.refuse(refusal);
                return;
            }
            // The database is T's, its journal untouched, and this image knows every migration T
            // ran. The damaged snapshot goes with T's directory, first: a start cut short after
            // that finds no snapshot, and ends the same way.
            self.note(format!(
                "the database snapshot of the update {version} is damaged ({problem}), so the image's \
                 version {} runs the database as the update left it",
                self.inputs.image
            ));
            if installed {
                self.push(Effect::Discard(version.clone()));
                set_aside = true;
            }
        }
        if !ran && snapshot.is_present() {
            self.push(Effect::RemoveSnapshot(version.clone()));
        }
        let under_way = started.is_some();
        let record = match started {
            Some(record) => record,
            None => {
                let record = RolledBack {
                    version: version.clone(),
                    to: trial.from.clone(),
                    at: self.inputs.now_ms,
                    reason,
                };
                // Recorded before the database is touched, with the attempts used up: from here on
                // every start finishes this rollback, whatever it finds, until it is done.
                self.push(Effect::WriteLaunch(LaunchState {
                    active: state.active.clone(),
                    trial: Some(Trial {
                        attempts: trial.attempts.max(MAX_ATTEMPTS),
                        ..trial.clone()
                    }),
                    rolled_back: Some(record.clone()),
                }));
                record
            }
        };
        let restored = record
            .to
            .as_ref()
            .map_or_else(|| "the image's version".to_owned(), ToString::to_string);
        self.note(format!(
            "rolling the update {version} back to {restored}: {}",
            describe(record.reason)
        ));
        if ran && snapshot == Snapshot::Sound {
            self.push(Effect::RemoveJournal);
            self.push(Effect::RestoreSnapshot(version.clone()));
        } else if ran && !under_way && !set_aside {
            self.note(format!(
                "no database snapshot of the update {version} is left to restore"
            ));
        }
        // Set aside while the trial is still recorded: once it is gone from the state, nothing
        // says this directory is to go.
        if installed && !set_aside {
            self.push(Effect::Discard(version.clone()));
        }
        *state = LaunchState {
            active: trial.from.clone(),
            trial: None,
            rolled_back: Some(record),
        };
        self.push(Effect::WriteLaunch(state.clone()));
    }

    /// R5.
    fn active(&mut self, active: Option<&ReleaseVersion>) -> Then {
        let inputs = self.inputs;
        let Some(version) = active else {
            return Then::RunSelf;
        };
        if *version <= inputs.image {
            return Then::RunSelf;
        }
        if inputs.failed_exec.as_ref() == Some(version) {
            self.note(format!(
                "the update {version} could not be started, so the image's version {} runs instead",
                inputs.image
            ));
            return Then::RunSelf;
        }
        match self.check(version) {
            Ok(()) => Then::Exec {
                version: version.clone(),
                trial: false,
            },
            Err(problem) => {
                self.note(format!(
                    "the installed update {version} can't be started ({problem}), so the image's version {} \
                     runs instead",
                    inputs.image
                ));
                Then::RunSelf
            }
        }
    }

    fn check(&self, version: &ReleaseVersion) -> Result<(), DirProblem> {
        self.installed
            .iter()
            .find(|dir| dir.version == *version)
            .map_or(Err(DirProblem::Missing), |dir| dir.check.clone())
    }

    fn snapshot(&self, version: &ReleaseVersion) -> &Snapshot {
        self.installed
            .iter()
            .find(|dir| dir.version == *version)
            .map_or(&Snapshot::Absent, |dir| &dir.snapshot)
    }

    /// Adds an effect. Two state writes in a row are one: only the second would last.
    fn push(&mut self, effect: Effect) {
        debug_assert_eq!(self.inputs.mode, Mode::Serve, "only serve changes files");
        if matches!(
            (&effect, self.effects.last()),
            (Effect::WriteLaunch(_), Some(Effect::WriteLaunch(_)))
        ) {
            self.effects.pop();
        }
        self.effects.push(effect);
    }

    fn note(&mut self, note: String) {
        self.notes.push(note);
    }

    /// Ends the plan with this refusal, whatever else it decides: no effect is carried out.
    fn refuse(&mut self, message: String) {
        self.refusal.get_or_insert(message);
    }

    fn finish(self, then: Then) -> Plan {
        match self.refusal {
            Some(message) => Plan {
                effects: Vec::new(),
                then: Then::Refuse(message),
                notes: self.notes,
            },
            None => Plan {
                effects: self.effects,
                then,
                notes: self.notes,
            },
        }
    }
}

/// Why a trial that ran can't be rolled back over its damaged snapshot, and the ways back.
/// `untouched`: no rollback is under way, so the database is as the trial left it, journal and all.
fn damaged_snapshot(trial: &Trial, problem: &str, untouched: bool) -> String {
    let version = &trial.version;
    let snapshot = format!("DATA_DIR/{UPDATES_DIR}/{version}/{SNAPSHOT_FILE}");
    let backup = format!(
        "restore the newest pre-update backup from DATA_DIR/{BACKUPS_DIR} into an empty data \
         directory with `loreforge restore`{}; it lacks the edits made after it was written",
        trial.from.as_ref().map_or_else(String::new, |from| format!(
            ", run by an image of version {from} or newer"
        ))
    );
    if untouched {
        format!(
            "the update {version} must be rolled back, but its database snapshot {snapshot} is \
             damaged ({problem}), so nothing was changed: the database is as the update left it. \
             An image of version {version} or newer runs it as it is and keeps every edit: start \
             one. Otherwise {backup}"
        )
    } else {
        format!(
            "the update {version} is being rolled back, but its database snapshot {snapshot} is \
             damaged ({problem}), and the database may no longer be whole, so nothing was changed: \
             {backup}"
        )
    }
}

fn describe(reason: RollbackReason) -> &'static str {
    match reason {
        RollbackReason::DidNotStart => "it did not start",
        RollbackReason::Unverified => "its files no longer verify",
        RollbackReason::ExecFailed => "its binary could not be started",
    }
}

#[derive(Debug, thiserror::Error)]
#[error("could not {action}: {source}")]
pub struct ApplyError {
    pub action: String,
    #[source]
    pub source: io::Error,
}

/// Carries out `effects` in order in `data_dir`, stopping at the first that fails. Each one checks
/// again that `updates/` is a directory and not a link, and reaches nothing through a link.
pub fn apply(data_dir: &Path, effects: &[Effect]) -> Result<(), ApplyError> {
    let layout = Layout::new(data_dir);
    for effect in effects {
        apply_one(&layout, effect, &mut Steps::all()).map_err(|source| ApplyError {
            action: effect.to_string(),
            source,
        })?;
    }
    Ok(())
}

/// How many of an effect's steps (each a file operation or a sync) are carried out: all of them,
/// except in the crash tests, which stop after each one.
#[derive(Debug)]
pub(crate) struct Steps {
    left: usize,
    cut: bool,
    /// Restore a snapshot as across file systems, where no rename reaches `DATA_DIR` (tests).
    across: bool,
}

impl Steps {
    fn all() -> Self {
        Self {
            left: usize::MAX,
            cut: false,
            across: false,
        }
    }

    /// Whether the next step runs; once one doesn't, none does.
    fn next(&mut self) -> bool {
        if self.left == 0 {
            self.cut = true;
            return false;
        }
        self.left -= 1;
        true
    }
}

/// The crash tests' [`apply`] of one effect cut short after `steps` of its steps, restoring a
/// snapshot as across file systems when `across`. True when it was cut short, false when it had no
/// more steps than that.
#[cfg(test)]
pub(crate) fn apply_cut_across(
    data_dir: &Path,
    effect: &Effect,
    steps: usize,
    across: bool,
) -> io::Result<bool> {
    let mut budget = Steps {
        left: steps,
        cut: false,
        across,
    };
    apply_one(&Layout::new(data_dir), effect, &mut budget)?;
    Ok(budget.cut)
}

fn apply_one(layout: &Layout, effect: &Effect, steps: &mut Steps) -> io::Result<()> {
    let updates = layout.updates();
    if !layout::is_real_dir(&updates)? {
        return Err(io::Error::other(format!(
            "{UPDATES_DIR} is not a directory (missing, a symbolic link or a file)"
        )));
    }
    match effect {
        Effect::WriteLaunch(state) => {
            if steps.next() {
                launch_state::write(layout, state)?;
            }
            Ok(())
        }
        Effect::RemoveSnapshot(version) => {
            let dir = layout.version_dir(version);
            if layout::is_real_dir(&dir)? {
                if steps.next() {
                    remove_file_if_present(&layout.snapshot(version))?;
                }
                if steps.next() {
                    layout::sync_dir(&dir)?;
                }
            }
            Ok(())
        }
        Effect::RemoveJournal => {
            for journal in [
                layout.database_wal(),
                layout.database_shm(),
                layout.database_journal(),
            ] {
                if steps.next() {
                    remove_file_if_present(&journal)?;
                }
            }
            if steps.next() {
                layout::sync_dir(layout.data_dir())?;
            }
            Ok(())
        }
        Effect::RestoreSnapshot(version) => {
            let dir = layout.version_dir(version);
            if !layout::is_real_dir(&dir)? {
                return Ok(());
            }
            let snapshot = layout.snapshot(version);
            match fs::symlink_metadata(&snapshot) {
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(err),
                Ok(meta) if !meta.file_type().is_file() => {
                    return Err(io::Error::other(format!("{SNAPSHOT_FILE} is not a regular file")));
                }
                Ok(_) => {}
            }
            for journal in [
                layout.database_wal(),
                layout.database_shm(),
                layout.database_journal(),
            ] {
                if exists(&journal)? {
                    return Err(io::Error::other(format!(
                        "{} is still there",
                        journal.file_name().unwrap_or_default().to_string_lossy()
                    )));
                }
            }
            if steps.next() {
                let renamed = if steps.across {
                    Err(io::ErrorKind::CrossesDevices.into())
                } else {
                    fs::rename(&snapshot, layout.database())
                };
                match renamed {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
                        return copy_back(layout, &snapshot, &dir, steps);
                    }
                    Err(err) => return Err(err),
                }
            }
            if steps.next() {
                layout::sync_dir(layout.data_dir())?;
            }
            if steps.next() {
                layout::sync_dir(&dir)?;
            }
            Ok(())
        }
        Effect::Discard(version) => {
            let dir = layout.version_dir(version);
            match fs::symlink_metadata(&dir) {
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(err),
                Ok(meta) if meta.file_type().is_dir() => {
                    let failed = layout.failed_dir(version);
                    if steps.next() {
                        remove_any(&failed)?;
                    }
                    if steps.next() {
                        fs::rename(&dir, &failed)?;
                    }
                }
                Ok(_) => {
                    if steps.next() {
                        remove_link_or_file(&dir)?;
                    }
                }
            }
            if steps.next() {
                layout::sync_dir(&updates)?;
            }
            Ok(())
        }
    }
}

/// [`Effect::RestoreSnapshot`] when `updates/` is on another file system than `DATA_DIR` (a second
/// volume mounted there, or a union file system), which no rename crosses: the snapshot is copied
/// to [`Layout::database_restoring`] beside the database and synced, that copy is renamed over the
/// database, and only then is the snapshot removed. Cut short anywhere, the snapshot is there until
/// the database holds it, and the next start, which finishes the rollback, copies it again.
fn copy_back(layout: &Layout, snapshot: &Path, dir: &Path, steps: &mut Steps) -> io::Result<()> {
    let copy = layout.database_restoring();
    if steps.next() {
        remove_link_or_file_if_present(&copy)?;
        let mut from = layout::open_regular(snapshot).map_err(|problem| match problem {
            layout::OpenProblem::Io(err) => err,
            layout::OpenProblem::Missing | layout::OpenProblem::NotAFile => {
                io::Error::other(format!("{SNAPSHOT_FILE} is not a regular file"))
            }
        })?;
        // A new file: never one a link in its place points to.
        let mut to = fs::File::options().write(true).create_new(true).open(&copy)?;
        io::copy(&mut from, &mut to)?;
        to.sync_all()?;
    }
    if steps.next() {
        fs::rename(&copy, layout.database())?;
    }
    if steps.next() {
        layout::sync_dir(layout.data_dir())?;
    }
    if steps.next() {
        remove_file_if_present(snapshot)?;
    }
    if steps.next() {
        layout::sync_dir(dir)?;
    }
    Ok(())
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// [`remove_link_or_file`], when there is anything.
fn remove_link_or_file_if_present(path: &Path) -> io::Result<()> {
    match remove_link_or_file(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Removes a link (not what it points to) or a file.
fn remove_link_or_file(path: &Path) -> io::Result<()> {
    // Windows removes a link to a directory with `remove_dir`.
    fs::remove_file(path).or_else(|err| fs::remove_dir(path).map_err(|_| err))
}

/// Removes whatever `path` is: a directory with its contents (never following a link inside), or a
/// link or file.
fn remove_any(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
        Ok(meta) if meta.file_type().is_dir() => fs::remove_dir_all(path),
        Ok(_) => remove_link_or_file(path),
    }
}

#[cfg(test)]
mod tests;
