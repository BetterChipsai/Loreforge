#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use proptest::prelude::*;

use super::*;
use crate::update::launch_state::{Corrupt, LaunchState, RollbackReason, RolledBack, Stored, Trial};
use crate::update::layout::{DirProblem, Layout, ReleaseVersion, Snapshot};
use crate::update::manifest::ManifestError;
use crate::update::test_support::{Signer, host, install, marker_of, sqlite_bytes};

const NOW: i64 = 1_000;
const IMAGE: &str = "0.2.0";

fn v(text: &str) -> ReleaseVersion {
    ReleaseVersion::parse(text).unwrap()
}

fn ok(version: &str) -> Installed {
    Installed {
        version: v(version),
        check: Ok(()),
        snapshot: Snapshot::Absent,
    }
}

fn bad(version: &str) -> Installed {
    Installed {
        check: Err(DirProblem::BinaryHash),
        ..ok(version)
    }
}

fn link(version: &str) -> Installed {
    Installed {
        check: Err(DirProblem::NotADirectory),
        ..ok(version)
    }
}

/// Whose files couldn't be read just now.
fn unread(version: &str) -> Installed {
    Installed {
        check: Err(DirProblem::Read {
            file: "loreforge",
            error: "Input/output error".to_owned(),
        }),
        ..ok(version)
    }
}

fn unchecked(version: &str) -> Installed {
    Installed {
        check: Err(DirProblem::NotChecked),
        ..ok(version)
    }
}

fn snap(installed: Installed) -> Installed {
    Installed {
        snapshot: Snapshot::Sound,
        ..installed
    }
}

/// With a `rollback.db` that is no whole database.
fn damaged(installed: Installed) -> Installed {
    Installed {
        snapshot: Snapshot::Broken("it is not an SQLite database".to_owned()),
        ..installed
    }
}

fn active(version: Option<&str>) -> LaunchState {
    LaunchState {
        active: version.map(v),
        ..LaunchState::default()
    }
}

fn pending(from: Option<&str>, version: &str, attempts: u32) -> LaunchState {
    LaunchState {
        active: from.map(v),
        trial: Some(Trial {
            version: v(version),
            from: from.map(v),
            attempts,
            deadline_secs: 600,
            started_at: 500,
        }),
        rolled_back: None,
    }
}

fn record(version: &str, to: Option<&str>, reason: RollbackReason, at: i64) -> RolledBack {
    RolledBack {
        version: v(version),
        to: to.map(v),
        at,
        reason,
    }
}

/// `state` with its trial's rollback recorded, as a rollback starts.
fn marked(mut state: LaunchState, reason: RollbackReason) -> LaunchState {
    let trial = state.trial.as_mut().unwrap();
    trial.attempts = trial.attempts.max(MAX_ATTEMPTS);
    let (version, from) = (
        trial.version.to_string(),
        trial.from.as_ref().map(ToString::to_string),
    );
    state.rolled_back = Some(record(&version, from.as_deref(), reason, NOW));
    state
}

/// The state after rolling back `version` to `to`.
fn rolled_back(to: Option<&str>, version: &str, reason: RollbackReason, at: i64) -> LaunchState {
    LaunchState {
        active: to.map(v),
        trial: None,
        rolled_back: Some(record(version, to, reason, at)),
    }
}

/// The trial R3 rebuilds from a directory holding a snapshot.
fn rebuilt(from: Option<&str>, version: &str) -> LaunchState {
    let mut state = pending(from, version, MAX_ATTEMPTS);
    let trial = state.trial.as_mut().unwrap();
    trial.deadline_secs = REBUILT_DEADLINE_SECS;
    trial.started_at = NOW;
    state
}

fn with_attempts(mut state: LaunchState, attempts: u32) -> LaunchState {
    state.trial.as_mut().unwrap().attempts = attempts;
    state
}

fn inputs(mode: Mode, image: &str, disk: Disk) -> Inputs {
    Inputs {
        mode,
        launched: false,
        image: v(image),
        disk,
        failed_exec: None,
        now_ms: NOW,
    }
}

fn present(state: Stored, installed: Vec<Installed>) -> Disk {
    Disk::Present { state, installed }
}

fn serve(image: &str, state: LaunchState, installed: Vec<Installed>) -> Inputs {
    inputs(Mode::Serve, image, present(Stored::V1(state), installed))
}

fn cli(image: &str, state: LaunchState, installed: Vec<Installed>) -> Inputs {
    inputs(Mode::Cli, image, present(Stored::V1(state), installed))
}

fn launched(mut inputs: Inputs) -> Inputs {
    inputs.launched = true;
    inputs
}

fn failing(mut inputs: Inputs, version: &str) -> Inputs {
    inputs.failed_exec = Some(v(version));
    inputs
}

fn exec(version: &str) -> Then {
    Then::Exec {
        version: v(version),
        trial: false,
    }
}

fn exec_trial(version: &str) -> Then {
    Then::Exec {
        version: v(version),
        trial: true,
    }
}

/// The rollback effects of `version` when its snapshot is there.
fn restore(version: &str) -> [Effect; 2] {
    [Effect::RemoveJournal, Effect::RestoreSnapshot(v(version))]
}

fn write(state: LaunchState) -> Effect {
    Effect::WriteLaunch(state)
}

/// What a row expects.
enum Want {
    Then(Then),
    /// A refusal whose message contains this.
    Refuse(&'static str),
}

struct Row {
    name: &'static str,
    inputs: Inputs,
    effects: Vec<Effect>,
    want: Want,
}

fn row(name: &'static str, inputs: Inputs, effects: Vec<Effect>, then: Then) -> Row {
    Row {
        name,
        inputs,
        effects,
        want: Want::Then(then),
    }
}

fn refused(name: &'static str, inputs: Inputs, message: &'static str) -> Row {
    Row {
        name,
        inputs,
        effects: Vec::new(),
        want: Want::Refuse(message),
    }
}

/// Every rule and branch of `decide`, with the image at 0.2.0 unless a row says otherwise.
fn rows() -> Vec<Row> {
    use RollbackReason::{DidNotStart, ExecFailed, Unverified};

    let trial_04 = || pending(Some("0.3.0"), "0.4.0", 0);
    vec![
        row(
            "R0: an exempt command runs itself, even with a trial pending",
            inputs(
                Mode::Exempt,
                IMAGE,
                present(Stored::V1(trial_04()), vec![snap(ok("0.4.0"))]),
            ),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R0: serve started by a launcher runs itself, even with a trial pending",
            launched(serve(IMAGE, trial_04(), vec![ok("0.3.0"), snap(ok("0.4.0"))])),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R0: a command started by a launcher runs itself",
            launched(cli(IMAGE, active(Some("0.3.0")), vec![ok("0.3.0")])),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R0: serve with no updates directory runs itself",
            inputs(Mode::Serve, IMAGE, Disk::Absent),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R0: a command with no updates directory runs itself",
            inputs(Mode::Cli, IMAGE, Disk::Absent),
            vec![],
            Then::RunSelf,
        ),
        refused(
            "an unusable updates directory refuses serve",
            inputs(Mode::Serve, IMAGE, Disk::Unusable("it is a link".to_owned())),
            "it is a link",
        ),
        refused(
            "an unusable updates directory refuses a command",
            inputs(Mode::Cli, IMAGE, Disk::Unusable("it is a link".to_owned())),
            "can't be used",
        ),
        refused(
            "state of a newer format refuses serve",
            inputs(
                Mode::Serve,
                IMAGE,
                present(Stored::NewerFormat(2), vec![ok("0.3.0")]),
            ),
            "written by a newer launcher (format 2): pull the current image",
        ),
        refused(
            "state of a newer format refuses a command",
            inputs(Mode::Cli, IMAGE, present(Stored::NewerFormat(3), vec![])),
            "pull the current image",
        ),
        refused(
            "R1: a command is refused while a trial is pending",
            cli(IMAGE, trial_04(), vec![ok("0.3.0"), snap(ok("0.4.0"))]),
            UPDATE_IN_PROGRESS,
        ),
        refused(
            "R1: a command is refused while a trial is rolled back",
            cli(
                IMAGE,
                pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS),
                vec![ok("0.3.0"), snap(ok("0.4.0"))],
            ),
            UPDATE_IN_PROGRESS,
        ),
        refused(
            "R1: a command during a trial the server can't settle says why",
            cli(
                IMAGE,
                pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS),
                vec![ok("0.3.0"), damaged(ok("0.4.0"))],
            ),
            "DATA_DIR/updates/0.4.0/rollback.db is damaged",
        ),
        row(
            "R1: a command runs the verified active release",
            cli(IMAGE, active(Some("0.3.0")), vec![ok("0.3.0")]),
            vec![],
            exec("0.3.0"),
        ),
        row(
            "R1: a command runs itself when the active release isn't newer than the image",
            cli("0.3.0", active(Some("0.3.0")), vec![unchecked("0.3.0")]),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R1: a command runs itself when the active release doesn't verify",
            cli(IMAGE, active(Some("0.3.0")), vec![bad("0.3.0")]),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R1: a command leaves a stale snapshot alone",
            cli(IMAGE, active(Some("0.3.0")), vec![snap(ok("0.3.0"))]),
            vec![],
            exec("0.3.0"),
        ),
        Row {
            name: "R1 and R3: a missing state with a snapshot refuses a command, writing nothing",
            inputs: inputs(
                Mode::Cli,
                IMAGE,
                present(Stored::Missing, vec![ok("0.3.0"), snap(ok("0.4.0"))]),
            ),
            effects: vec![],
            want: Want::Refuse(UPDATE_IN_PROGRESS),
        },
        row(
            "R1 and R3: a missing state runs the one verified release for a command, writing nothing",
            inputs(
                Mode::Cli,
                IMAGE,
                present(Stored::Missing, vec![bad("0.3.0"), ok("0.4.0"), bad("0.5.0")]),
            ),
            vec![],
            exec("0.4.0"),
        ),
        row(
            "R1 and R3: a corrupt state, the same",
            inputs(
                Mode::Cli,
                IMAGE,
                present(
                    Stored::Corrupt(Corrupt::Format),
                    vec![bad("0.3.0"), ok("0.4.0"), bad("0.5.0")],
                ),
            ),
            vec![],
            exec("0.4.0"),
        ),
        row(
            "R1 and R3: with several verified releases a command runs the image's version",
            inputs(
                Mode::Cli,
                IMAGE,
                present(Stored::Missing, vec![ok("0.3.0"), ok("0.4.0")]),
            ),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R3: serve rebuilds a missing state from the one verified release above the image",
            inputs(
                Mode::Serve,
                IMAGE,
                present(
                    Stored::Missing,
                    vec![
                        unchecked("0.1.0"),
                        bad("0.3.0"),
                        ok("0.4.0"),
                        bad("0.5.0"),
                        link("0.6.0"),
                    ],
                ),
            ),
            vec![write(active(Some("0.4.0")))],
            exec("0.4.0"),
        ),
        row(
            "R3: with several verified releases, none is taken for the active one, and nothing is \
             written: once the operator removed the ones not wanted, the next start rebuilds again",
            inputs(
                Mode::Serve,
                IMAGE,
                present(Stored::Missing, vec![ok("0.3.0"), ok("0.4.0"), bad("0.5.0")]),
            ),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R3: a corrupt state with nothing verified above the image runs the image's version",
            inputs(
                Mode::Serve,
                IMAGE,
                present(
                    Stored::Corrupt(Corrupt::Json { line: 1, column: 1 }),
                    vec![unchecked("0.2.0"), bad("0.3.0"), link("0.4.0")],
                ),
            ),
            vec![write(active(None))],
            Then::RunSelf,
        ),
        row(
            "R3: a snapshot means a trial with its attempts used up, which is rolled back",
            inputs(
                Mode::Serve,
                IMAGE,
                present(
                    Stored::Corrupt(Corrupt::Format),
                    vec![ok("0.3.0"), snap(ok("0.4.0"))],
                ),
            ),
            [
                vec![write(marked(rebuilt(Some("0.3.0"), "0.4.0"), DidNotStart))],
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(Some("0.3.0"), "0.4.0", DidNotStart, NOW)),
                ],
            ]
            .concat(),
            exec("0.3.0"),
        ),
        row(
            "R3: the newest snapshot is the trial; one in an older release is stale",
            inputs(
                Mode::Serve,
                IMAGE,
                present(Stored::Missing, vec![snap(bad("0.3.0")), snap(ok("0.4.0"))]),
            ),
            [
                vec![write(marked(rebuilt(None, "0.4.0"), DidNotStart))],
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(None, "0.4.0", DidNotStart, NOW)),
                    Effect::RemoveSnapshot(v("0.3.0")),
                ],
            ]
            .concat(),
            Then::RunSelf,
        ),
        row(
            "R4a: an image at least as new as a trial that never ran drops it and its snapshot",
            serve(
                "0.5.0",
                pending(Some("0.3.0"), "0.4.0", 0),
                vec![unchecked("0.3.0"), snap(unchecked("0.4.0"))],
            ),
            vec![Effect::RemoveSnapshot(v("0.4.0")), write(active(None))],
            Then::RunSelf,
        ),
        row(
            "R4a: an image at least as new as a trial that ran restores the snapshot for the image",
            serve(
                "0.5.0",
                pending(Some("0.3.0"), "0.4.0", 1),
                vec![unchecked("0.3.0"), snap(unchecked("0.4.0"))],
            ),
            [
                vec![write(marked(pending(Some("0.3.0"), "0.4.0", 1), DidNotStart))],
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(Some("0.3.0"), "0.4.0", DidNotStart, NOW)),
                ],
            ]
            .concat(),
            Then::RunSelf,
        ),
        row(
            "R4a: an image at least as new as a trial that never ran drops even a damaged snapshot",
            serve(
                "0.4.0",
                pending(None, "0.4.0", 0),
                vec![damaged(unchecked("0.4.0"))],
            ),
            vec![Effect::RemoveSnapshot(v("0.4.0")), write(active(None))],
            Then::RunSelf,
        ),
        row(
            "R4a: an image of the trial's version, with no snapshot left, keeps an earlier rollback's record",
            serve(
                "0.4.0",
                LaunchState {
                    rolled_back: Some(record("0.3.1", None, Unverified, 7)),
                    ..pending(None, "0.4.0", 0)
                },
                vec![unchecked("0.4.0")],
            ),
            vec![write(LaunchState {
                rolled_back: Some(record("0.3.1", None, Unverified, 7)),
                ..active(None)
            })],
            Then::RunSelf,
        ),
        row(
            "R4c before R4a: a trial that used up its attempts is rolled back even under a newer image",
            serve(
                "0.5.0",
                pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS),
                vec![unchecked("0.3.0"), snap(unchecked("0.4.0"))],
            ),
            [
                vec![write(marked(
                    pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS),
                    DidNotStart,
                ))],
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(Some("0.3.0"), "0.4.0", DidNotStart, NOW)),
                ],
            ]
            .concat(),
            Then::RunSelf,
        ),
        row(
            "R4b: a trial that doesn't verify and never ran is rolled back: the database is its snapshot",
            serve(IMAGE, trial_04(), vec![ok("0.3.0"), snap(bad("0.4.0"))]),
            vec![
                Effect::RemoveSnapshot(v("0.4.0")),
                write(marked(trial_04(), Unverified)),
                Effect::Discard(v("0.4.0")),
                write(rolled_back(Some("0.3.0"), "0.4.0", Unverified, NOW)),
            ],
            exec("0.3.0"),
        ),
        row(
            "R4b: a trial that doesn't verify and ran is rolled back to its snapshot",
            serve(
                IMAGE,
                pending(Some("0.3.0"), "0.4.0", 1),
                vec![ok("0.3.0"), snap(bad("0.4.0"))],
            ),
            [
                vec![write(marked(pending(Some("0.3.0"), "0.4.0", 1), Unverified))],
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(Some("0.3.0"), "0.4.0", Unverified, NOW)),
                ],
            ]
            .concat(),
            exec("0.3.0"),
        ),
        refused(
            "R4b: a trial that never ran and can't be read just now waits for the next start",
            serve(IMAGE, trial_04(), vec![ok("0.3.0"), snap(unread("0.4.0"))]),
            "can't be read just now (its loreforge can't be read: Input/output error), so nothing \
             was changed",
        ),
        row(
            "R4b: a trial that ran and can't be read is rolled back to its snapshot",
            serve(
                IMAGE,
                pending(Some("0.3.0"), "0.4.0", 1),
                vec![ok("0.3.0"), snap(unread("0.4.0"))],
            ),
            [
                vec![write(marked(pending(Some("0.3.0"), "0.4.0", 1), Unverified))],
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(Some("0.3.0"), "0.4.0", Unverified, NOW)),
                ],
            ]
            .concat(),
            exec("0.3.0"),
        ),
        row(
            "R4b: a trial that never ran with no snapshot is not started",
            serve(IMAGE, trial_04(), vec![ok("0.3.0"), ok("0.4.0")]),
            vec![
                write(marked(trial_04(), Unverified)),
                Effect::Discard(v("0.4.0")),
                write(rolled_back(Some("0.3.0"), "0.4.0", Unverified, NOW)),
            ],
            exec("0.3.0"),
        ),
        row(
            "R4b: a trial that never ran with a damaged snapshot is not started, and nothing restored",
            serve(IMAGE, trial_04(), vec![ok("0.3.0"), damaged(ok("0.4.0"))]),
            vec![
                Effect::RemoveSnapshot(v("0.4.0")),
                write(marked(trial_04(), Unverified)),
                Effect::Discard(v("0.4.0")),
                write(rolled_back(Some("0.3.0"), "0.4.0", Unverified, NOW)),
            ],
            exec("0.3.0"),
        ),
        row(
            "R4b: a trial with no directory: nothing to restore or set aside",
            serve(IMAGE, pending(None, "0.4.0", 1), vec![]),
            vec![write(rolled_back(None, "0.4.0", Unverified, NOW))],
            Then::RunSelf,
        ),
        row(
            "R4b: a linked trial directory is removed and nothing is restored through it",
            serve(IMAGE, pending(None, "0.4.0", 0), vec![link("0.4.0")]),
            vec![
                write(marked(pending(None, "0.4.0", 0), Unverified)),
                Effect::Discard(v("0.4.0")),
                write(rolled_back(None, "0.4.0", Unverified, NOW)),
            ],
            Then::RunSelf,
        ),
        row(
            "R4c: a trial that used up its attempts is rolled back",
            serve(
                IMAGE,
                pending(None, "0.4.0", MAX_ATTEMPTS),
                vec![snap(ok("0.4.0"))],
            ),
            [
                vec![write(marked(pending(None, "0.4.0", MAX_ATTEMPTS), DidNotStart))],
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(None, "0.4.0", DidNotStart, NOW)),
                ],
            ]
            .concat(),
            Then::RunSelf,
        ),
        row(
            "R4c: a rollback under way keeps its reason and time, and isn't recorded again",
            serve(
                IMAGE,
                LaunchState {
                    rolled_back: Some(record("0.4.0", Some("0.3.0"), Unverified, 7)),
                    ..pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS)
                },
                vec![ok("0.3.0"), snap(ok("0.4.0"))],
            ),
            [
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(Some("0.3.0"), "0.4.0", Unverified, 7)),
                ],
            ]
            .concat(),
            exec("0.3.0"),
        ),
        row(
            "R4c: a rollback under way whose snapshot is restored already",
            serve(
                IMAGE,
                LaunchState {
                    rolled_back: Some(record("0.4.0", Some("0.3.0"), ExecFailed, 7)),
                    ..pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS + 1)
                },
                vec![ok("0.3.0"), ok("0.4.0")],
            ),
            vec![
                Effect::Discard(v("0.4.0")),
                write(rolled_back(Some("0.3.0"), "0.4.0", ExecFailed, 7)),
            ],
            exec("0.3.0"),
        ),
        row(
            "R4c: a record of another rollback is not this one's",
            serve(
                IMAGE,
                LaunchState {
                    rolled_back: Some(record("0.4.0", None, Unverified, 7)),
                    ..pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS)
                },
                vec![ok("0.3.0"), snap(ok("0.4.0"))],
            ),
            [
                vec![write(marked(
                    pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS),
                    DidNotStart,
                ))],
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(Some("0.3.0"), "0.4.0", DidNotStart, NOW)),
                ],
            ]
            .concat(),
            exec("0.3.0"),
        ),
        row(
            "R4c: a trial whose exec failed on its last attempt is rolled back as exec_failed",
            failing(
                serve(
                    IMAGE,
                    pending(None, "0.4.0", MAX_ATTEMPTS),
                    vec![snap(ok("0.4.0"))],
                ),
                "0.4.0",
            ),
            [
                vec![write(marked(pending(None, "0.4.0", MAX_ATTEMPTS), ExecFailed))],
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(None, "0.4.0", ExecFailed, NOW)),
                ],
            ]
            .concat(),
            Then::RunSelf,
        ),
        refused(
            "R4c: a trial that ran is not rolled back over a damaged snapshot, and nothing changes",
            serve(
                IMAGE,
                pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS),
                vec![ok("0.3.0"), damaged(ok("0.4.0")), snap(ok("0.2.5"))],
            ),
            "DATA_DIR/updates/0.4.0/rollback.db is damaged (it is not an SQLite database)",
        ),
        refused(
            "R4c: the refusal names both ways back, and the image the backup needs",
            serve(
                IMAGE,
                pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS),
                vec![ok("0.3.0"), damaged(ok("0.4.0"))],
            ),
            "An image of version 0.4.0 or newer runs it as it is and keeps every edit: start one. \
             Otherwise restore the newest pre-update backup from DATA_DIR/backups into an empty data \
             directory with `loreforge restore`, run by an image of version 0.3.0 or newer; it lacks \
             the edits made after it was written",
        ),
        row(
            "R4a: an image at least as new as a trial that ran runs its database over a damaged snapshot",
            serve(
                "0.4.0",
                pending(Some("0.3.0"), "0.4.0", 1),
                vec![unchecked("0.3.0"), damaged(unchecked("0.4.0"))],
            ),
            vec![
                Effect::Discard(v("0.4.0")),
                write(rolled_back(Some("0.3.0"), "0.4.0", DidNotStart, NOW)),
            ],
            Then::RunSelf,
        ),
        row(
            "R4c: a trial out of attempts over a damaged snapshot under a newer image, the same",
            serve(
                "0.5.0",
                pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS),
                vec![unchecked("0.3.0"), damaged(unchecked("0.4.0"))],
            ),
            vec![
                Effect::Discard(v("0.4.0")),
                write(rolled_back(Some("0.3.0"), "0.4.0", DidNotStart, NOW)),
            ],
            Then::RunSelf,
        ),
        refused(
            "R4c: a rollback under way over a damaged snapshot refuses under any image",
            serve(
                "0.5.0",
                LaunchState {
                    rolled_back: Some(record("0.4.0", Some("0.3.0"), DidNotStart, 7)),
                    ..pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS)
                },
                vec![unchecked("0.3.0"), damaged(unchecked("0.4.0"))],
            ),
            "the database may no longer be whole, so nothing was changed: restore the newest \
             pre-update backup",
        ),
        row(
            "R3: under an image at least as new, a damaged snapshot beside a lost state is set aside",
            inputs(
                Mode::Serve,
                "0.4.0",
                present(Stored::Missing, vec![damaged(unchecked("0.4.0"))]),
            ),
            vec![
                write(rebuilt(None, "0.4.0")),
                Effect::Discard(v("0.4.0")),
                write(rolled_back(None, "0.4.0", DidNotStart, NOW)),
            ],
            Then::RunSelf,
        ),
        refused(
            "R3: a damaged snapshot under a lost state refuses too, writing nothing",
            inputs(
                Mode::Serve,
                IMAGE,
                present(Stored::Missing, vec![ok("0.3.0"), damaged(ok("0.4.0"))]),
            ),
            "pre-update backup",
        ),
        row(
            "R4d: a trial with a damaged snapshot gets its second attempt",
            serve(
                IMAGE,
                pending(Some("0.3.0"), "0.4.0", 1),
                vec![ok("0.3.0"), damaged(ok("0.4.0"))],
            ),
            vec![write(pending(Some("0.3.0"), "0.4.0", 2))],
            exec_trial("0.4.0"),
        ),
        row(
            "R4e: a trial whose exec just failed is rolled back",
            failing(
                serve(IMAGE, pending(None, "0.4.0", 1), vec![snap(ok("0.4.0"))]),
                "0.4.0",
            ),
            [
                vec![write(marked(pending(None, "0.4.0", 1), ExecFailed))],
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(None, "0.4.0", ExecFailed, NOW)),
                ],
            ]
            .concat(),
            Then::RunSelf,
        ),
        row(
            "R4d: the trial starts, its attempt counted first",
            serve(IMAGE, trial_04(), vec![ok("0.3.0"), snap(ok("0.4.0"))]),
            vec![write(with_attempts(trial_04(), 1))],
            exec_trial("0.4.0"),
        ),
        row(
            "R4d: the second attempt",
            serve(
                IMAGE,
                pending(Some("0.3.0"), "0.4.0", 1),
                vec![ok("0.3.0"), snap(ok("0.4.0"))],
            ),
            vec![write(pending(Some("0.3.0"), "0.4.0", 2))],
            exec_trial("0.4.0"),
        ),
        row(
            "R4d: a trial from the image's version, the snapshot of another release left for later",
            serve(
                IMAGE,
                pending(None, "0.4.0", 0),
                vec![snap(ok("0.3.0")), snap(ok("0.4.0"))],
            ),
            vec![write(pending(None, "0.4.0", 1))],
            exec_trial("0.4.0"),
        ),
        row(
            "Rollback to a release that no longer verifies runs the image's version",
            serve(
                IMAGE,
                pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS),
                vec![bad("0.3.0"), snap(ok("0.4.0"))],
            ),
            [
                vec![write(marked(
                    pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS),
                    DidNotStart,
                ))],
                restore("0.4.0").to_vec(),
                vec![
                    Effect::Discard(v("0.4.0")),
                    write(rolled_back(Some("0.3.0"), "0.4.0", DidNotStart, NOW)),
                ],
            ]
            .concat(),
            Then::RunSelf,
        ),
        row(
            "R5: nothing active runs the image's version",
            serve(IMAGE, LaunchState::default(), vec![]),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R5: an image at least as new as the active release runs itself",
            serve("0.3.0", active(Some("0.3.0")), vec![unchecked("0.3.0")]),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R5: the verified active release runs",
            serve(IMAGE, active(Some("0.3.0")), vec![ok("0.3.0")]),
            vec![],
            exec("0.3.0"),
        ),
        row(
            "R5: an image older than the active release still runs it",
            serve("0.1.0", active(Some("0.3.0")), vec![ok("0.3.0")]),
            vec![],
            exec("0.3.0"),
        ),
        row(
            "R5: an active release that doesn't verify: the image's version runs",
            serve(IMAGE, active(Some("0.3.0")), vec![bad("0.3.0")]),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R5: an active release with no directory: the image's version runs",
            serve(IMAGE, active(Some("0.3.0")), vec![]),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R5: an active release whose exec just failed: the image's version runs",
            failing(serve(IMAGE, active(Some("0.3.0")), vec![ok("0.3.0")]), "0.3.0"),
            vec![],
            Then::RunSelf,
        ),
        row(
            "R5: an install whose commit failed left its snapshot beside the state it wrote first: \
             the snapshot goes, and nothing is restored",
            serve(IMAGE, LaunchState::default(), vec![snap(ok("0.4.0"))]),
            vec![Effect::RemoveSnapshot(v("0.4.0"))],
            Then::RunSelf,
        ),
        row(
            "R5: with no trial pending, serve removes stale snapshots",
            serve(
                IMAGE,
                active(Some("0.3.0")),
                vec![snap(unchecked("0.1.0")), snap(ok("0.3.0"))],
            ),
            vec![
                Effect::RemoveSnapshot(v("0.1.0")),
                Effect::RemoveSnapshot(v("0.3.0")),
            ],
            exec("0.3.0"),
        ),
    ]
}

#[test]
fn every_rule_decides_as_designed() {
    for row in rows() {
        let plan = decide(&row.inputs);
        assert_eq!(plan.effects, row.effects, "{}: effects", row.name);
        match row.want {
            Want::Then(then) => assert_eq!(plan.then, then, "{}", row.name),
            Want::Refuse(message) => assert!(
                matches!(&plan.then, Then::Refuse(refusal) if refusal.contains(message)),
                "{}: {:?}",
                row.name,
                plan.then
            ),
        }
    }
}

#[test]
fn notes_say_what_happened() {
    let notes = |inputs: &Inputs| decide(inputs).notes.join("\n");
    let unverified = notes(&serve(IMAGE, active(Some("0.3.0")), vec![bad("0.3.0")]));
    assert!(
        unverified.contains("0.3.0")
            && unverified.contains(&DirProblem::BinaryHash.to_string())
            && unverified.contains("0.2.0"),
        "{unverified}"
    );
    let rollback = notes(&serve(
        IMAGE,
        pending(Some("0.3.0"), "0.4.0", MAX_ATTEMPTS),
        vec![ok("0.3.0"), snap(ok("0.4.0"))],
    ));
    assert!(
        rollback.contains("rolling the update 0.4.0 back to 0.3.0: it did not start"),
        "{rollback}"
    );
    let corrupt = notes(&inputs(
        Mode::Serve,
        IMAGE,
        present(Stored::Corrupt(Corrupt::TooLarge), vec![]),
    ));
    assert!(corrupt.contains("rebuilt"), "{corrupt}");
    let trial = notes(&serve(IMAGE, pending(None, "0.4.0", 0), vec![snap(ok("0.4.0"))]));
    assert!(trial.contains("attempt 1 of 2"), "{trial}");
    let unsnapped = notes(&serve(IMAGE, pending(None, "0.4.0", 0), vec![ok("0.4.0")]));
    assert!(unsnapped.contains("no sound database snapshot"), "{unsnapped}");
    let several = notes(&inputs(
        Mode::Serve,
        IMAGE,
        present(Stored::Missing, vec![ok("0.3.0"), ok("0.4.0")]),
    ));
    assert!(several.contains("0.3.0, 0.4.0 all verify"), "{several}");
    // Nothing to say when all is as usual.
    assert_eq!(notes(&serve(IMAGE, active(Some("0.3.0")), vec![ok("0.3.0")])), "");
    assert_eq!(
        notes(&inputs(Mode::Serve, IMAGE, present(Stored::Missing, vec![]))),
        ""
    );
}

#[test]
fn the_mode_comes_from_the_arguments_as_this_binary_parses_them() {
    let mode = |args: &[&str]| Mode::from_args(args);
    // Whatever runs the server: what the restart after an install and Docker repeat as they were.
    for args in [&[][..], &["serve"], &["--"], &["serve", "--"]] {
        assert_eq!(mode(args), Mode::Serve, "{args:?}");
    }
    for command in EXEMPT_COMMANDS {
        assert_eq!(mode(&[command]), Mode::Exempt, "{command}");
        assert_eq!(mode(&[command, "--help"]), Mode::Exempt, "{command}");
    }
    for args in [
        &["--help"][..],
        &["-h"],
        &["--version"],
        &["-V"],
        &["help"],
        &["migrate"],
        &["backup", "--output", "-"],
        &["restore", "x.tar"],
        &["reindex"],
        &["create-user", "--username", "x"],
        &["seed-demo"],
        &["serve", "--help"],
        &["serve", "serve"],
        &["serve", "--port"],
        &["Serve"],
        &[""],
        &["--", "serve"],
        &["--no-such-flag"],
    ] {
        assert_eq!(mode(args), Mode::Cli, "{args:?}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let args = [OsString::from_vec(vec![b's', 0xff])];
        assert_eq!(Mode::from_args(&args), Mode::Cli);
    }
    let os = |value: &str| OsString::from(value);
    assert!(is_launched(Some(&os("1"))));
    for not in ["", "0", "true", "1 ", " 1", "yes"] {
        assert!(!is_launched(Some(&os(not))), "{not:?}");
    }
    assert!(!is_launched(None));
    assert!(bypasses(Mode::Exempt, false) && bypasses(Mode::Serve, true) && bypasses(Mode::Cli, true));
    assert!(!bypasses(Mode::Serve, false) && !bypasses(Mode::Cli, false));
}

#[test]
fn effects_describe_themselves() {
    let described: Vec<String> = [
        write(LaunchState::default()),
        Effect::RemoveSnapshot(v("0.4.0")),
        Effect::RemoveJournal,
        Effect::RestoreSnapshot(v("0.4.0")),
        Effect::Discard(v("0.4.0")),
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    assert_eq!(
        described,
        [
            "write updates/launch.json",
            "remove updates/0.4.0/rollback.db",
            "remove loreforge.db-wal, loreforge.db-shm and loreforge.db-journal",
            "restore loreforge.db from updates/0.4.0/rollback.db",
            "set updates/0.4.0 aside as updates/.failed-0.4.0",
        ]
    );
}

// --- Properties over random inputs ---------------------------------------------------------------

fn version() -> impl Strategy<Value = ReleaseVersion> {
    (1..=6_u64).prop_map(|minor| ReleaseVersion::new(0, minor, 0))
}

fn check() -> impl Strategy<Value = Result<(), DirProblem>> {
    prop_oneof![
        5 => Just(Ok(())),
        1 => Just(Err(DirProblem::BinaryHash)),
        1 => Just(Err(DirProblem::NotADirectory)),
        1 => Just(Err(DirProblem::Manifest(ManifestError::UntrustedKey))),
        1 => Just(Err(DirProblem::NotChecked)),
        1 => Just(Err(DirProblem::Read {
            file: "loreforge",
            error: "Input/output error".to_owned(),
        })),
    ]
}

fn snapshot() -> impl Strategy<Value = Snapshot> {
    prop_oneof![
        4 => Just(Snapshot::Absent),
        4 => Just(Snapshot::Sound),
        1 => Just(Snapshot::Broken("it is not an SQLite database".to_owned())),
    ]
}

/// Installed directories as [`observe`] reports them: a link never holds a snapshot.
fn installed() -> impl Strategy<Value = Vec<Installed>> {
    prop::collection::btree_map(version(), (check(), snapshot()), 0..=6).prop_map(|dirs| {
        dirs.into_iter()
            .map(|(version, (check, snapshot))| {
                let snapshot = if check == Err(DirProblem::NotADirectory) {
                    Snapshot::Absent
                } else {
                    snapshot
                };
                Installed {
                    version,
                    check,
                    snapshot,
                }
            })
            .collect()
    })
}

fn reason() -> impl Strategy<Value = RollbackReason> {
    prop_oneof![
        Just(RollbackReason::DidNotStart),
        Just(RollbackReason::Unverified),
        Just(RollbackReason::ExecFailed),
    ]
}

/// Valid format-1 states over the versions, some with a rollback under way.
fn launch_state() -> impl Strategy<Value = LaunchState> {
    (
        prop::option::of(version()),
        prop::option::of((version(), version(), any::<bool>(), 0..=3_u32)),
        prop::option::of((version(), version(), any::<bool>(), reason())),
        any::<bool>(),
        reason(),
    )
        .prop_map(|(active, trial, rolled_back, under_way, under_way_reason)| {
            let trial = trial.and_then(|(a, b, from_image, attempts)| {
                (a != b).then(|| Trial {
                    version: a.clone().max(b.clone()),
                    from: (!from_image).then(|| a.min(b)),
                    attempts,
                    deadline_secs: 600,
                    started_at: 500,
                })
            });
            let rolled_back = match &trial {
                Some(trial) if under_way => Some(RolledBack {
                    version: trial.version.clone(),
                    to: trial.from.clone(),
                    at: 7,
                    reason: under_way_reason,
                }),
                _ => rolled_back.and_then(|(a, b, to_image, reason)| {
                    (a != b).then(|| RolledBack {
                        version: a.clone().max(b.clone()),
                        to: (!to_image).then(|| a.min(b)),
                        at: 7,
                        reason,
                    })
                }),
            };
            LaunchState {
                active: trial.as_ref().map_or(active, |trial| trial.from.clone()),
                trial,
                rolled_back,
            }
        })
}

fn stored() -> impl Strategy<Value = Stored> {
    prop_oneof![
        1 => Just(Stored::Missing),
        1 => Just(Stored::Corrupt(Corrupt::Format)),
        1 => (2..5_u64).prop_map(Stored::NewerFormat),
        6 => launch_state().prop_map(Stored::V1),
    ]
}

fn disk() -> impl Strategy<Value = Disk> {
    prop_oneof![
        1 => Just(Disk::Absent),
        1 => Just(Disk::Unusable("it can't be read".to_owned())),
        8 => (stored(), installed()).prop_map(|(state, installed)| Disk::Present { state, installed }),
    ]
}

fn mode() -> impl Strategy<Value = Mode> {
    prop_oneof![3 => Just(Mode::Serve), 1 => Just(Mode::Exempt), 2 => Just(Mode::Cli)]
}

fn any_inputs() -> impl Strategy<Value = Inputs> {
    (
        mode(),
        prop::bool::weighted(0.2),
        version(),
        disk(),
        prop::option::weighted(0.2, version()),
    )
        .prop_map(|(mode, launched, image, disk, failed_exec)| Inputs {
            mode,
            launched,
            image,
            disk,
            failed_exec,
            now_ms: NOW,
        })
}

/// The trial pending in `inputs`, as stored or as R3 rebuilds it.
fn pending_trial(inputs: &Inputs) -> Option<ReleaseVersion> {
    match &inputs.disk {
        Disk::Present {
            state: Stored::V1(state),
            ..
        } => state.trial.as_ref().map(|trial| trial.version.clone()),
        Disk::Present {
            state: Stored::Missing | Stored::Corrupt(_),
            installed,
        } => installed
            .iter()
            .filter(|dir| dir.snapshot.is_present())
            .map(|dir| dir.version.clone())
            .max(),
        _ => None,
    }
}

/// Whether `inputs` can happen: the exec of a pending trial fails only once its attempt is counted,
/// and a rollback is recorded together with the trial's attempts used up.
fn possible(inputs: &Inputs) -> bool {
    let Disk::Present {
        state:
            Stored::V1(LaunchState {
                trial: Some(trial),
                rolled_back,
                ..
            }),
        ..
    } = &inputs.disk
    else {
        return true;
    };
    let under_way = rolled_back
        .as_ref()
        .is_some_and(|record| record.version == trial.version && record.to == trial.from);
    let failed = inputs.failed_exec.as_ref() == Some(&trial.version);
    (!failed || trial.attempts > 0) && (!under_way || trial.attempts >= MAX_ATTEMPTS)
}

/// The snapshot `version` holds in `inputs`.
fn snapshot_in(inputs: &Inputs, version: &ReleaseVersion) -> Snapshot {
    match &inputs.disk {
        Disk::Present { installed, .. } => installed
            .iter()
            .find(|dir| dir.version == *version)
            .map_or(Snapshot::Absent, |dir| dir.snapshot.clone()),
        _ => Snapshot::Absent,
    }
}

/// A faithful model of the files the effects change.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Model {
    /// Whose database `loreforge.db` is: `None` the live one, else the snapshot restored.
    database: Option<ReleaseVersion>,
    /// `loreforge.db-wal`, `-shm` and `-journal` are there.
    journal: bool,
    state: Stored,
    dirs: BTreeMap<ReleaseVersion, Installed>,
    failed: BTreeSet<ReleaseVersion>,
    /// The trial pending when the model was made: the only snapshot that may be restored.
    pending: Option<ReleaseVersion>,
}

impl Model {
    fn new(inputs: &Inputs) -> Option<Self> {
        let Disk::Present { state, installed } = &inputs.disk else {
            return None;
        };
        Some(Self {
            database: None,
            journal: true,
            state: state.clone(),
            dirs: installed
                .iter()
                .map(|dir| (dir.version.clone(), dir.clone()))
                .collect(),
            failed: BTreeSet::new(),
            pending: pending_trial(inputs),
        })
    }

    fn disk(&self) -> Disk {
        Disk::Present {
            state: self.state.clone(),
            installed: self.dirs.values().cloned().collect(),
        }
    }

    fn apply(&mut self, effect: &Effect) {
        let is_link = |dir: &Installed| dir.check == Err(DirProblem::NotADirectory);
        match effect {
            Effect::WriteLaunch(state) => {
                // As written and read back: a state the format can't hold would read as corrupt.
                let stored = launch_state::parse(&launch_state::encode(state));
                assert_eq!(stored, Stored::V1(state.clone()), "written as it was meant");
                self.state = stored;
            }
            Effect::RemoveSnapshot(version) => {
                if let Some(dir) = self.dirs.get_mut(version) {
                    dir.snapshot = Snapshot::Absent;
                }
            }
            Effect::RemoveJournal => self.journal = false,
            Effect::RestoreSnapshot(version) => {
                if let Some(dir) = self.dirs.get_mut(version).filter(|dir| dir.snapshot.is_present()) {
                    assert!(
                        !self.journal,
                        "{version}'s snapshot was restored beside the old journal"
                    );
                    assert_eq!(
                        dir.snapshot,
                        Snapshot::Sound,
                        "{version}'s damaged snapshot was restored"
                    );
                    assert_eq!(
                        Some(version),
                        self.pending.as_ref(),
                        "only the pending trial's snapshot is restored"
                    );
                    dir.snapshot = Snapshot::Absent;
                    self.database = Some(version.clone());
                }
            }
            Effect::Discard(version) => {
                if let Some(dir) = self.dirs.remove(version)
                    && !is_link(&dir)
                {
                    self.failed.insert(version.clone());
                }
            }
        }
    }

    fn apply_all(&mut self, effects: &[Effect]) {
        for effect in effects {
            self.apply(effect);
        }
    }

    /// A start after a crash: a new process, so no failed exec, possibly under another `image`
    /// and at another time. When it execs the version whose exec failed in `crashed`, that exec
    /// fails again, and it decides once more. Returns the last decision.
    fn restart(&mut self, crashed: &Inputs, image: &ReleaseVersion, now_ms: i64) -> Plan {
        let fresh = Inputs {
            disk: self.disk(),
            failed_exec: None,
            image: image.clone(),
            now_ms,
            ..crashed.clone()
        };
        let plan = decide(&fresh);
        self.apply_all(&plan.effects);
        match &plan.then {
            Then::Exec { version, .. } if crashed.failed_exec.as_ref() == Some(version) => {
                let again = decide(&Inputs {
                    disk: self.disk(),
                    failed_exec: Some(version.clone()),
                    ..fresh
                });
                self.apply_all(&again.effects);
                again
            }
            _ => plan,
        }
    }

    /// The model with every rollback's reason the same: a rollback that this process records as
    /// `exec_failed` (its exec of the trial on its last attempt failed) is `did_not_start` for the
    /// process that restarts after a crash, which never tried that exec.
    fn without_reasons(&self) -> Self {
        let mut model = self.clone();
        if let Stored::V1(LaunchState {
            rolled_back: Some(record),
            ..
        }) = &mut model.state
        {
            record.reason = RollbackReason::DidNotStart;
        }
        model
    }

    /// No trial is pending and no snapshot is left. A lost state with no snapshot beside it stays
    /// lost while several releases verify and none can be named active (R3), and means no trial.
    fn settled(&self) -> bool {
        let no_trial = match &self.state {
            Stored::V1(state) => state.trial.is_none(),
            Stored::Missing | Stored::Corrupt(_) => true,
            Stored::NewerFormat(_) => false,
        };
        no_trial && self.dirs.values().all(|dir| !dir.snapshot.is_present())
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// What the launcher must never do, whatever it finds.
    #[test]
    fn the_launcher_keeps_its_promises(inputs in any_inputs()) {
        let plan = decide(&inputs);
        if let Then::Exec { version, trial } = &plan.then {
            // Never an unverified version, one at or below the image's, or one whose exec failed.
            let Disk::Present { installed, .. } = &inputs.disk else {
                return Err(TestCaseError::fail("exec without an updates directory"));
            };
            prop_assert!(installed.iter().any(|dir| dir.version == *version && dir.check.is_ok()));
            prop_assert!(*version > inputs.image);
            prop_assert_ne!(inputs.failed_exec.as_ref(), Some(version));
            if *trial {
                // A trial only for serve, the pending one, its attempt counted first, and its
                // first start only with a sound snapshot to roll back to.
                prop_assert_eq!(inputs.mode, Mode::Serve);
                prop_assert_eq!(pending_trial(&inputs), Some(version.clone()));
                let Some(Effect::WriteLaunch(state)) = plan.effects.last() else {
                    return Err(TestCaseError::fail("a trial started without counting the attempt"));
                };
                let counted = state.trial.as_ref().map(|trial| (&trial.version, trial.attempts));
                prop_assert!(matches!(counted, Some((on_trial, 1..=MAX_ATTEMPTS)) if on_trial == version));
                if counted.is_some_and(|(_, attempts)| attempts == 1) {
                    prop_assert_eq!(snapshot_in(&inputs, version), Snapshot::Sound);
                }
            }
        }
        if inputs.launched || inputs.mode == Mode::Exempt {
            prop_assert_eq!(&plan.then, &Then::RunSelf);
        }
        if inputs.mode != Mode::Serve || inputs.launched {
            prop_assert!(plan.effects.is_empty(), "{:?}", plan.effects);
        }
        if matches!(plan.then, Then::Refuse(_)) {
            prop_assert!(plan.effects.is_empty());
        }
        // The database is restored only from the pending trial's sound snapshot, right after its
        // journal is removed, and only that trial is set aside.
        let pending = pending_trial(&inputs);
        for (at, effect) in plan.effects.iter().enumerate() {
            match effect {
                Effect::RemoveJournal => {
                    prop_assert!(pending.is_some());
                    let next = plan.effects.get(at + 1);
                    let restores = matches!(
                        next,
                        Some(Effect::RestoreSnapshot(version)) if Some(version) == pending.as_ref()
                    );
                    prop_assert!(restores, "{:?}", plan.effects);
                }
                Effect::RestoreSnapshot(version) => {
                    prop_assert_eq!(Some(version), pending.as_ref());
                    prop_assert_eq!(snapshot_in(&inputs, version), Snapshot::Sound);
                    let before = at.checked_sub(1).and_then(|before| plan.effects.get(before));
                    prop_assert_eq!(before, Some(&Effect::RemoveJournal));
                }
                Effect::Discard(version) => prop_assert_eq!(Some(version), pending.as_ref()),
                Effect::WriteLaunch(_) | Effect::RemoveSnapshot(_) => {}
            }
        }
    }

    /// A start cut short after any number of a plan's effects, followed by a restart (a new
    /// process: no failed exec; an exec that failed before fails again) under the same image, ends
    /// where the uninterrupted start ended; and a finished plan is a fixed point.
    #[test]
    fn every_interrupted_plan_converges(inputs in any_inputs()) {
        let inputs = Inputs { mode: Mode::Serve, launched: false, ..inputs };
        prop_assume!(possible(&inputs));
        let Some(start) = Model::new(&inputs) else {
            return Ok(());
        };
        let plan = decide(&inputs);
        let mut finished = start.clone();
        finished.apply_all(&plan.effects);
        let trial_exec_failed = inputs.failed_exec.is_some() && inputs.failed_exec == pending_trial(&inputs);
        for cut in 0..plan.effects.len() {
            let mut model = start.clone();
            model.apply_all(&plan.effects[..cut]);
            let resumed = model.restart(&inputs, &inputs.image, inputs.now_ms);
            if trial_exec_failed {
                prop_assert_eq!(model.without_reasons(), finished.without_reasons(), "cut after {} of {:?}", cut, plan.effects);
            } else {
                prop_assert_eq!(&model, &finished, "cut after {} of {:?}", cut, plan.effects);
            }
            prop_assert_eq!(&resumed.then, &plan.then);
        }
        if !matches!(plan.then, Then::Exec { trial: true, .. }) {
            let again = decide(&Inputs { disk: finished.disk(), ..inputs.clone() });
            prop_assert!(again.effects.is_empty(), "{:?} after {:?}", again.effects, plan.effects);
            prop_assert_eq!(again.then, plan.then);
        }
    }

    /// Whatever image a start cut short is restarted under, and whenever: a database whose journal
    /// is gone is never run before its snapshot is back (the model checks that only the pending
    /// trial's sound snapshot is restored, after the journal is gone), nothing unverified or not
    /// newer than that image is started, and one more uninterrupted start settles everything.
    #[test]
    fn a_restart_under_any_image_stays_safe(inputs in any_inputs(), image in version()) {
        let inputs = Inputs { mode: Mode::Serve, launched: false, ..inputs };
        prop_assume!(possible(&inputs));
        let Some(start) = Model::new(&inputs) else {
            return Ok(());
        };
        let plan = decide(&inputs);
        for cut in 0..=plan.effects.len() {
            let mut model = start.clone();
            model.apply_all(&plan.effects[..cut]);
            let resumed = model.restart(&inputs, &image, inputs.now_ms + 1_000);
            prop_assert!(
                model.journal || model.database.is_some(),
                "the database runs without its journal: cut after {} of {:?}, then {:?}",
                cut, plan.effects, resumed.effects
            );
            if let Then::Exec { version, .. } = &resumed.then {
                prop_assert!(*version > image);
                prop_assert!(model.dirs.get(version).is_some_and(|dir| dir.check.is_ok()));
            }
            if matches!(resumed.then, Then::RunSelf | Then::Exec { trial: false, .. }) {
                prop_assert!(model.settled(), "{:?} after {:?}", model, resumed.effects);
                let again = decide(&Inputs {
                    disk: model.disk(),
                    failed_exec: None,
                    image: image.clone(),
                    ..inputs.clone()
                });
                prop_assert!(again.effects.is_empty(), "{:?}", again.effects);
            }
        }
    }
}

// --- Real files ------------------------------------------------------------------------------------

const LIVE_DATABASE: &str = "the live database";

fn live_database() -> Vec<u8> {
    sqlite_bytes(LIVE_DATABASE)
}

fn snapshot_of(version: &str) -> Vec<u8> {
    sqlite_bytes(&format!("the database before {version}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Release {
    Good,
    /// Its binary was changed after it was installed.
    Tampered,
    /// `updates/<version>` links to a good release elsewhere in the data directory.
    Linked,
}

/// What a scenario's release holds as its `rollback.db`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Snap {
    No,
    Yes,
    /// Half of one, as a disk that lost what it was told to keep would leave it.
    CutShort,
}

#[allow(clippy::large_enum_variant)]
enum Launch {
    Missing,
    Bytes(&'static [u8]),
    State(LaunchState),
}

struct Scenario {
    name: &'static str,
    image: &'static str,
    launch: Launch,
    /// Version, what it is, and its snapshot: none, a sound one, or one cut short.
    releases: Vec<(&'static str, Release, Snap)>,
    failed_exec: Option<&'static str>,
    then: Then,
}

/// A data directory as the server and the install job leave it, with files the launcher must
/// never touch.
fn build(data: &Path, scenario: &Scenario, signer: &Signer) {
    let layout = Layout::new(data);
    fs::write(layout.database(), live_database()).unwrap();
    fs::write(layout.database_wal(), b"the live write-ahead log").unwrap();
    fs::write(layout.database_shm(), b"the live shared memory").unwrap();
    fs::write(layout.database_journal(), b"a hot rollback journal").unwrap();
    fs::write(data.join(".serve.lock"), b"").unwrap();
    fs::create_dir_all(data.join("assets/one")).unwrap();
    fs::write(data.join("assets/one/original"), b"an asset").unwrap();
    fs::create_dir(layout.updates()).unwrap();
    fs::write(layout.status_file(), b"{}").unwrap();
    fs::create_dir(layout.updates().join(".staging-0.9.0-abc123")).unwrap();
    fs::write(
        layout.updates().join(".staging-0.9.0-abc123/loreforge"),
        b"staged",
    )
    .unwrap();
    for &(version, release, snapshot) in &scenario.releases {
        let target = match release {
            Release::Good | Release::Tampered => layout.clone(),
            Release::Linked => Layout::new(data.join("elsewhere")),
        };
        fs::create_dir_all(target.updates()).unwrap();
        install(&target, signer, version, b"the binary");
        if release == Release::Tampered {
            fs::write(target.binary(&v(version)), b"the binarY").unwrap();
        }
        match snapshot {
            Snap::No => {}
            Snap::Yes => fs::write(target.snapshot(&v(version)), snapshot_of(version)).unwrap(),
            Snap::CutShort => {
                let whole = snapshot_of(version);
                fs::write(target.snapshot(&v(version)), &whole[..whole.len() / 2]).unwrap();
            }
        }
        if release == Release::Linked {
            #[cfg(unix)]
            std::os::unix::fs::symlink(
                format!("../elsewhere/updates/{version}"),
                layout.version_dir(&v(version)),
            )
            .unwrap();
        }
    }
    match &scenario.launch {
        Launch::Missing => {}
        Launch::Bytes(bytes) => fs::write(layout.launch_file(), bytes).unwrap(),
        Launch::State(state) => launch_state::write(&layout, state).unwrap(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Dir,
    File(Vec<u8>),
    Link(PathBuf),
}

/// Everything under `root`, links not followed.
fn tree(root: &Path) -> BTreeMap<PathBuf, Node> {
    fn walk(root: &Path, dir: &Path, nodes: &mut BTreeMap<PathBuf, Node>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().to_owned();
            let file_type = fs::symlink_metadata(&path).unwrap().file_type();
            if file_type.is_symlink() {
                nodes.insert(relative, Node::Link(fs::read_link(&path).unwrap()));
            } else if file_type.is_dir() {
                nodes.insert(relative, Node::Dir);
                walk(root, &path, nodes);
            } else {
                nodes.insert(relative, Node::File(fs::read(&path).unwrap()));
            }
        }
    }
    let mut nodes = BTreeMap::new();
    walk(root, root, &mut nodes);
    nodes
}

/// Fails naming the paths that differ, without dumping every file.
fn assert_same_tree(actual: &BTreeMap<PathBuf, Node>, expected: &BTreeMap<PathBuf, Node>, context: &str) {
    let paths: BTreeSet<&PathBuf> = actual.keys().chain(expected.keys()).collect();
    let differ: Vec<String> = paths
        .into_iter()
        .filter(|path| actual.get(*path) != expected.get(*path))
        .map(|path| {
            let state = |node: Option<&Node>| match node {
                None => "missing".to_owned(),
                Some(Node::Dir) => "a directory".to_owned(),
                Some(Node::File(bytes)) => {
                    format!("{:?}", String::from_utf8_lossy(&bytes[..bytes.len().min(60)]))
                }
                Some(Node::Link(target)) => format!("a link to {}", target.display()),
            };
            format!(
                "{}: {} instead of {}",
                path.display(),
                state(actual.get(path)),
                state(expected.get(path))
            )
        })
        .collect();
    assert!(differ.is_empty(), "{context}:\n{}", differ.join("\n"));
}

/// A copy of the data directory `from`, links copied as links.
fn copy(from: &Path) -> tempfile::TempDir {
    let to = tempfile::tempdir().unwrap();
    for (path, node) in tree(from) {
        let target = to.path().join(&path);
        match node {
            Node::Dir => fs::create_dir(&target).unwrap(),
            Node::File(bytes) => fs::write(&target, bytes).unwrap(),
            Node::Link(_link) => {
                #[cfg(unix)]
                std::os::unix::fs::symlink(_link, &target).unwrap();
            }
        }
    }
    to
}

fn observed(data: &Path, scenario: &Scenario, signer: &Signer, failed_exec: Option<&str>) -> Inputs {
    let image = v(scenario.image);
    Inputs {
        mode: Mode::Serve,
        launched: false,
        disk: observe(&Layout::new(data), &image, &signer.roots(), &host(scenario.image)),
        image,
        failed_exec: failed_exec.map(v),
        now_ms: NOW,
    }
}

/// Checks that the database is there: the live one, or a whole snapshot.
fn check_database(data: &Path, context: &str) {
    let database = fs::read(Layout::new(data).database()).expect("the database is never lost");
    let marker = marker_of(&database);
    assert!(
        database == live_database()
            || (marker.starts_with("the database before ") && database == sqlite_bytes(&marker)),
        "{context}: {marker:?}"
    );
}

/// Applies one effect, restoring a snapshot as across file systems when `across`.
fn apply_effect(data: &Path, effect: &Effect, across: bool) {
    if across {
        apply_cut_across(data, effect, usize::MAX, true).unwrap_or_else(|err| panic!("{effect}: {err}"));
    } else {
        apply(data, std::slice::from_ref(effect)).unwrap_or_else(|err| panic!("{effect}: {err}"));
    }
}

/// Applies the effects one at a time, checking after each that the database is there and before
/// each restore that no journal is; restoring a snapshot as across file systems when `across`.
fn apply_checked_across(data: &Path, effects: &[Effect], across: bool) {
    let layout = Layout::new(data);
    for effect in effects {
        if matches!(effect, Effect::RestoreSnapshot(_)) {
            for journal in [
                layout.database_wal(),
                layout.database_shm(),
                layout.database_journal(),
            ] {
                assert!(
                    fs::symlink_metadata(&journal).is_err(),
                    "{} is there when the snapshot is renamed in",
                    journal.display()
                );
            }
        }
        apply_effect(data, effect, across);
        check_database(data, &effect.to_string());
    }
}

/// A start after a crash: a new process, so no failed exec. When it execs the version whose exec
/// failed in the start that crashed, that fails again, and it decides once more. Returns the last
/// decision.
fn restart(data: &Path, scenario: &Scenario, signer: &Signer, across: bool) -> Plan {
    let resumed = decide(&observed(data, scenario, signer, None));
    apply_checked_across(data, &resumed.effects, across);
    match (&resumed.then, scenario.failed_exec) {
        (Then::Exec { version, .. }, Some(failed)) if *version == v(failed) => {
            let again = decide(&observed(data, scenario, signer, Some(failed)));
            apply_checked_across(data, &again.effects, across);
            again
        }
        _ => resumed,
    }
}

fn same_then(actual: &Then, expected: &Then) -> bool {
    match (actual, expected) {
        (Then::Refuse(_), Then::Refuse(_)) => true,
        _ => actual == expected,
    }
}

/// [`run_with`] as on one file system, and again across two when the plan restores a snapshot.
fn run(scenario: &Scenario) {
    if run_with(scenario, false) {
        run_with(scenario, true);
    }
}

/// The crash test of one scenario (see [`every_interrupted_plan_converges_on_real_files`]), with
/// `updates/` as if on another file system than the database when `across`. True when the plan
/// restores a snapshot.
fn run_with(scenario: &Scenario, across: bool) -> bool {
    let name = format!(
        "{}{}",
        scenario.name,
        if across { " (across file systems)" } else { "" }
    );
    let name = name.as_str();
    let signer = Signer::new();
    let template = tempfile::tempdir().unwrap();
    build(template.path(), scenario, &signer);
    let before = tree(template.path());

    let reference = copy(template.path());
    let plan = decide(&observed(
        reference.path(),
        scenario,
        &signer,
        scenario.failed_exec,
    ));
    assert!(same_then(&plan.then, &scenario.then), "{name}: {plan:?}");
    apply_checked_across(reference.path(), &plan.effects, across);
    let after = tree(reference.path());

    // Nothing changed outside `updates/` but the database and its journals.
    let allowed = [
        "loreforge.db",
        "loreforge.db-wal",
        "loreforge.db-shm",
        "loreforge.db-journal",
    ];
    let paths: BTreeSet<&PathBuf> = before.keys().chain(after.keys()).collect();
    for path in paths {
        if before.get(path) != after.get(path) {
            assert!(
                path.starts_with("updates") || allowed.iter().any(|name| path == Path::new(name)),
                "{name}: {} changed",
                path.display()
            );
        }
    }

    // Cut short after each step of each effect (a file operation or a sync), then restarted.
    for (at, effect) in plan.effects.iter().enumerate() {
        for steps in 0.. {
            let data = copy(template.path());
            apply_checked_across(data.path(), &plan.effects[..at], across);
            let cut = apply_cut_across(data.path(), effect, steps, across).unwrap();
            if !cut && at + 1 == plan.effects.len() {
                // Not cut short at all: the start after it is the second start below.
                break;
            }
            let context = format!(
                "{name}: cut after {steps} steps of {effect} ({at} of {:?})",
                plan.effects
            );
            check_database(data.path(), &context);
            let resumed = restart(data.path(), scenario, &signer, across);
            assert_same_tree(&tree(data.path()), &after, &context);
            assert_eq!(resumed.then, plan.then, "{context}");
            if !cut {
                break;
            }
        }
    }

    if !matches!(plan.then, Then::Exec { trial: true, .. }) {
        let again = decide(&observed(
            reference.path(),
            scenario,
            &signer,
            scenario.failed_exec,
        ));
        assert_eq!(again.effects, [], "{name}: a second start changes nothing");
        assert_eq!(again.then, plan.then, "{name}");
    }
    plan.effects
        .iter()
        .any(|effect| matches!(effect, Effect::RestoreSnapshot(_)))
}

fn scenarios() -> Vec<Scenario> {
    use Release::{Good, Linked, Tampered};
    use RollbackReason::Unverified;
    use Snap::{CutShort, No, Yes};

    let mut scenarios = vec![
        Scenario {
            name: "R3: a lost state runs the one verified release",
            image: IMAGE,
            launch: Launch::Missing,
            releases: vec![
                ("0.3.0", Tampered, No),
                ("0.4.0", Good, No),
                ("0.5.0", Tampered, No),
            ],
            failed_exec: None,
            then: exec("0.4.0"),
        },
        Scenario {
            name: "R3: a lost state with several verified releases runs the image's version",
            image: IMAGE,
            launch: Launch::Missing,
            releases: vec![("0.3.0", Good, No), ("0.4.0", Good, No)],
            failed_exec: None,
            then: Then::RunSelf,
        },
        Scenario {
            name: "R3: a corrupt state with a snapshot rolls back",
            image: IMAGE,
            launch: Launch::Bytes(b"{\"format\": 1, \"active\": "),
            releases: vec![("0.3.0", Good, No), ("0.4.0", Good, Yes)],
            failed_exec: None,
            then: exec("0.3.0"),
        },
        Scenario {
            name: "R3: a corrupt state with a snapshot cut short refuses and changes nothing",
            image: IMAGE,
            launch: Launch::Bytes(b"{\"format\": 1, \"active\": "),
            releases: vec![("0.3.0", Good, No), ("0.4.0", Good, CutShort)],
            failed_exec: None,
            then: Then::Refuse(String::new()),
        },
        Scenario {
            name: "R4a: an image past a trial that never ran drops it",
            image: "0.5.0",
            launch: Launch::State(pending(Some("0.3.0"), "0.4.0", 0)),
            releases: vec![("0.3.0", Good, No), ("0.4.0", Good, Yes)],
            failed_exec: None,
            then: Then::RunSelf,
        },
        Scenario {
            name: "R4a: an image past a trial that ran restores its snapshot",
            image: "0.5.0",
            launch: Launch::State(pending(Some("0.3.0"), "0.4.0", 1)),
            releases: vec![("0.3.0", Good, No), ("0.4.0", Good, Yes)],
            failed_exec: None,
            then: Then::RunSelf,
        },
        Scenario {
            name: "R4a: an image past a trial that ran runs its database over a snapshot cut short",
            image: "0.4.0",
            launch: Launch::State(pending(Some("0.3.0"), "0.4.0", 1)),
            releases: vec![("0.3.0", Good, No), ("0.4.0", Good, CutShort)],
            failed_exec: None,
            then: Then::RunSelf,
        },
        Scenario {
            name: "R4c: a trial out of attempts rolls back under a newer image",
            image: "0.5.0",
            launch: Launch::State(pending(Some("0.3.0"), "0.4.0", 2)),
            releases: vec![("0.3.0", Good, No), ("0.4.0", Good, Yes)],
            failed_exec: None,
            then: Then::RunSelf,
        },
        Scenario {
            name: "R4b: a tampered trial that never ran is set aside, its snapshot removed",
            image: IMAGE,
            launch: Launch::State(pending(Some("0.3.0"), "0.4.0", 0)),
            releases: vec![("0.3.0", Good, No), ("0.4.0", Tampered, Yes)],
            failed_exec: None,
            then: exec("0.3.0"),
        },
        Scenario {
            name: "R4b: a tampered trial that ran rolls back",
            image: IMAGE,
            launch: Launch::State(pending(Some("0.3.0"), "0.4.0", 1)),
            releases: vec![("0.3.0", Good, No), ("0.4.0", Tampered, Yes)],
            failed_exec: None,
            then: exec("0.3.0"),
        },
        Scenario {
            name: "R4b: a trial with no directory",
            image: IMAGE,
            launch: Launch::State(pending(None, "0.4.0", 1)),
            releases: vec![],
            failed_exec: None,
            then: Then::RunSelf,
        },
        Scenario {
            name: "R4b: a trial that never ran with no snapshot isn't started",
            image: IMAGE,
            launch: Launch::State(pending(None, "0.4.0", 0)),
            releases: vec![("0.4.0", Good, No)],
            failed_exec: None,
            then: Then::RunSelf,
        },
        Scenario {
            name: "R4b: a trial that never ran with a snapshot cut short isn't started",
            image: IMAGE,
            launch: Launch::State(pending(None, "0.4.0", 0)),
            releases: vec![("0.4.0", Good, CutShort)],
            failed_exec: None,
            then: Then::RunSelf,
        },
        Scenario {
            name: "R4c: a trial that did not start rolls back",
            image: IMAGE,
            launch: Launch::State(pending(None, "0.4.0", 2)),
            releases: vec![("0.4.0", Good, Yes)],
            failed_exec: None,
            then: Then::RunSelf,
        },
        Scenario {
            name: "R4c: a trial that ran refuses to roll back over a snapshot cut short",
            image: IMAGE,
            launch: Launch::State(pending(None, "0.4.0", 2)),
            releases: vec![("0.4.0", Good, CutShort)],
            failed_exec: None,
            then: Then::Refuse(String::new()),
        },
        Scenario {
            name: "R4c: a rollback under way is finished",
            image: IMAGE,
            launch: Launch::State(LaunchState {
                rolled_back: Some(record("0.4.0", Some("0.3.0"), Unverified, 7)),
                ..pending(Some("0.3.0"), "0.4.0", 2)
            }),
            releases: vec![("0.3.0", Good, No), ("0.4.0", Good, Yes)],
            failed_exec: None,
            then: exec("0.3.0"),
        },
        Scenario {
            name: "R4e: a trial whose exec failed rolls back",
            image: IMAGE,
            launch: Launch::State(pending(None, "0.4.0", 1)),
            releases: vec![("0.4.0", Good, Yes)],
            failed_exec: Some("0.4.0"),
            then: Then::RunSelf,
        },
        Scenario {
            name: "R4d: the trial starts",
            image: IMAGE,
            launch: Launch::State(pending(Some("0.3.0"), "0.4.0", 0)),
            releases: vec![("0.3.0", Good, No), ("0.4.0", Good, Yes)],
            failed_exec: None,
            then: exec_trial("0.4.0"),
        },
        Scenario {
            name: "R5: a stale snapshot is removed",
            image: IMAGE,
            launch: Launch::State(active(Some("0.3.0"))),
            releases: vec![("0.3.0", Good, Yes)],
            failed_exec: None,
            then: exec("0.3.0"),
        },
        Scenario {
            name: "R5: an image older than the active release runs it",
            image: "0.1.0",
            launch: Launch::State(active(Some("0.3.0"))),
            releases: vec![("0.3.0", Good, No)],
            failed_exec: None,
            then: exec("0.3.0"),
        },
        Scenario {
            name: "R5: an active release whose exec failed: the image runs",
            image: IMAGE,
            launch: Launch::State(active(Some("0.3.0"))),
            releases: vec![("0.3.0", Good, CutShort)],
            failed_exec: Some("0.3.0"),
            then: Then::RunSelf,
        },
        Scenario {
            name: "R5: a tampered active release falls back to the image",
            image: IMAGE,
            launch: Launch::State(active(Some("0.3.0"))),
            releases: vec![("0.3.0", Tampered, No)],
            failed_exec: None,
            then: Then::RunSelf,
        },
    ];
    if cfg!(unix) {
        scenarios.push(Scenario {
            name: "R4b: a linked trial is removed, and nothing is restored through the link",
            image: IMAGE,
            launch: Launch::State(pending(None, "0.4.0", 0)),
            releases: vec![("0.4.0", Linked, Yes)],
            failed_exec: None,
            then: Then::RunSelf,
        });
    }
    scenarios
}

/// The crash test on real files: every plan, cut short after each step of each of its effects and
/// started again (as a new process, whose exec of a version that failed before fails again), ends
/// where it would have ended; the database is there and whole at every step; no journal is there
/// when a snapshot is renamed in; and nothing outside `updates/` but the database's files changes.
#[test]
fn every_interrupted_plan_converges_on_real_files() {
    for scenario in scenarios() {
        run(&scenario);
    }
}

#[test]
fn a_rollback_restores_the_snapshot_without_the_old_journal() {
    use Release::Good;
    let scenario = Scenario {
        name: "rollback",
        image: IMAGE,
        launch: Launch::State(pending(Some("0.3.0"), "0.4.0", 2)),
        releases: vec![("0.3.0", Good, Snap::No), ("0.4.0", Good, Snap::Yes)],
        failed_exec: None,
        then: exec("0.3.0"),
    };
    let signer = Signer::new();
    let data = tempfile::tempdir().unwrap();
    build(data.path(), &scenario, &signer);
    let layout = Layout::new(data.path());
    let plan = decide(&observed(data.path(), &scenario, &signer, None));
    apply(data.path(), &plan.effects).unwrap();

    assert_eq!(fs::read(layout.database()).unwrap(), snapshot_of("0.4.0"));
    // The trial's journals went with its database: SQLite would play either back into the
    // restored one.
    assert!(fs::symlink_metadata(layout.database_wal()).is_err());
    assert!(fs::symlink_metadata(layout.database_shm()).is_err());
    assert!(fs::symlink_metadata(layout.database_journal()).is_err());
    assert!(!layout.version_dir(&v("0.4.0")).exists());
    assert!(layout.failed_dir(&v("0.4.0")).join("loreforge").is_file());
    assert!(!layout.failed_dir(&v("0.4.0")).join("rollback.db").exists());
    assert_eq!(
        launch_state::read(&layout).unwrap(),
        Stored::V1(rolled_back(
            Some("0.3.0"),
            "0.4.0",
            RollbackReason::DidNotStart,
            NOW
        ))
    );
}

#[test]
fn a_snapshot_on_another_file_system_is_copied_back() {
    let data = tempfile::tempdir().unwrap();
    let layout = Layout::new(data.path());
    fs::create_dir_all(layout.version_dir(&v("0.4.0"))).unwrap();
    fs::write(layout.database(), live_database()).unwrap();
    fs::write(layout.snapshot(&v("0.4.0")), snapshot_of("0.4.0")).unwrap();
    // A copy a start cut short left behind, or a link someone put there: neither is written through.
    let elsewhere = data.path().join("elsewhere");
    fs::write(&elsewhere, b"not to be touched").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, layout.database_restoring()).unwrap();
    #[cfg(not(unix))]
    fs::write(layout.database_restoring(), b"half a copy").unwrap();

    let restore = Effect::RestoreSnapshot(v("0.4.0"));
    assert!(!apply_cut_across(data.path(), &restore, usize::MAX, true).unwrap());
    assert_eq!(fs::read(layout.database()).unwrap(), snapshot_of("0.4.0"));
    assert!(fs::symlink_metadata(layout.snapshot(&v("0.4.0"))).is_err());
    assert!(fs::symlink_metadata(layout.database_restoring()).is_err());
    assert_eq!(fs::read(&elsewhere).unwrap(), b"not to be touched");
    // Done is done.
    apply_cut_across(data.path(), &restore, usize::MAX, true).unwrap();
    assert_eq!(fs::read(layout.database()).unwrap(), snapshot_of("0.4.0"));

    // Still refused while a journal is there.
    fs::write(layout.snapshot(&v("0.4.0")), snapshot_of("0.4.0")).unwrap();
    fs::write(layout.database(), live_database()).unwrap();
    fs::write(layout.database_wal(), b"wal").unwrap();
    assert!(apply_cut_across(data.path(), &restore, usize::MAX, true).is_err());
    assert_eq!(fs::read(layout.database()).unwrap(), live_database());
}

#[test]
fn a_trial_that_never_ran_is_set_aside_without_touching_the_database() {
    let scenario = Scenario {
        name: "set aside",
        image: IMAGE,
        launch: Launch::State(pending(None, "0.4.0", 0)),
        releases: vec![("0.4.0", Release::Tampered, Snap::Yes)],
        failed_exec: None,
        then: Then::RunSelf,
    };
    let signer = Signer::new();
    let data = tempfile::tempdir().unwrap();
    build(data.path(), &scenario, &signer);
    let before = tree(data.path());
    let plan = decide(&observed(data.path(), &scenario, &signer, None));
    apply(data.path(), &plan.effects).unwrap();
    let after = tree(data.path());
    for name in [
        "loreforge.db",
        "loreforge.db-wal",
        "loreforge.db-shm",
        "loreforge.db-journal",
    ] {
        assert_eq!(after.get(Path::new(name)), before.get(Path::new(name)), "{name}");
    }
    assert!(
        !Layout::new(data.path())
            .failed_dir(&v("0.4.0"))
            .join("rollback.db")
            .exists()
    );
}

#[test]
fn restoring_is_refused_while_a_journal_is_there() {
    let data = tempfile::tempdir().unwrap();
    let layout = Layout::new(data.path());
    fs::create_dir_all(layout.version_dir(&v("0.4.0"))).unwrap();
    fs::write(layout.database(), live_database()).unwrap();
    fs::write(layout.snapshot(&v("0.4.0")), snapshot_of("0.4.0")).unwrap();
    for journal in [
        layout.database_wal(),
        layout.database_shm(),
        layout.database_journal(),
    ] {
        fs::write(&journal, b"journal").unwrap();
        let err = apply(data.path(), &[Effect::RestoreSnapshot(v("0.4.0"))]).unwrap_err();
        assert!(
            err.to_string()
                .starts_with("could not restore loreforge.db from updates/0.4.0/rollback.db: "),
            "{err}"
        );
        assert_eq!(fs::read(layout.database()).unwrap(), live_database());
        assert!(layout.snapshot(&v("0.4.0")).is_file());
        apply(data.path(), &[Effect::RemoveJournal]).unwrap();
    }
    apply(data.path(), &[Effect::RestoreSnapshot(v("0.4.0"))]).unwrap();
    assert_eq!(fs::read(layout.database()).unwrap(), snapshot_of("0.4.0"));
    // Done is done.
    apply(
        data.path(),
        &[Effect::RemoveJournal, Effect::RestoreSnapshot(v("0.4.0"))],
    )
    .unwrap();
    assert_eq!(fs::read(layout.database()).unwrap(), snapshot_of("0.4.0"));
}

#[test]
fn every_effect_can_be_applied_twice() {
    let effects = [
        write(pending(None, "0.4.0", 2)),
        Effect::RemoveSnapshot(v("0.3.0")),
        Effect::RemoveJournal,
        Effect::RestoreSnapshot(v("0.4.0")),
        Effect::Discard(v("0.4.0")),
    ];
    let data = tempfile::tempdir().unwrap();
    let layout = Layout::new(data.path());
    for version in ["0.3.0", "0.4.0"] {
        fs::create_dir_all(layout.version_dir(&v(version))).unwrap();
        fs::write(layout.snapshot(&v(version)), snapshot_of(version)).unwrap();
        fs::write(layout.binary(&v(version)), b"binary").unwrap();
    }
    fs::write(layout.database(), live_database()).unwrap();
    fs::write(layout.database_wal(), b"wal").unwrap();
    fs::write(layout.database_journal(), b"journal").unwrap();
    let once = copy(data.path());
    apply(once.path(), &effects).unwrap();
    for effect in &effects {
        apply(data.path(), std::slice::from_ref(effect)).unwrap();
        let after_once = tree(data.path());
        apply(data.path(), std::slice::from_ref(effect)).unwrap();
        assert_eq!(tree(data.path()), after_once, "{effect}");
    }
    assert_eq!(tree(data.path()), tree(once.path()));
}

#[test]
fn discarding_replaces_an_older_failed_directory_and_removes_a_file() {
    let data = tempfile::tempdir().unwrap();
    let layout = Layout::new(data.path());
    fs::create_dir_all(layout.version_dir(&v("0.4.0"))).unwrap();
    fs::write(layout.binary(&v("0.4.0")), b"new").unwrap();
    fs::create_dir_all(layout.failed_dir(&v("0.4.0")).join("deep")).unwrap();
    fs::write(layout.failed_dir(&v("0.4.0")).join("deep/old"), b"old").unwrap();
    apply(data.path(), &[Effect::Discard(v("0.4.0"))]).unwrap();
    assert_eq!(
        tree(&layout.failed_dir(&v("0.4.0"))),
        BTreeMap::from([(PathBuf::from("loreforge"), Node::File(b"new".to_vec()))])
    );

    fs::write(layout.version_dir(&v("0.5.0")), b"a file").unwrap();
    apply(data.path(), &[Effect::Discard(v("0.5.0"))]).unwrap();
    assert!(fs::symlink_metadata(layout.version_dir(&v("0.5.0"))).is_err());
    assert!(fs::symlink_metadata(layout.failed_dir(&v("0.5.0"))).is_err());
}

#[test]
fn effects_need_a_real_updates_directory() {
    let data = tempfile::tempdir().unwrap();
    let err = apply(data.path(), &[write(LaunchState::default())]).unwrap_err();
    assert!(
        err.to_string()
            .starts_with("could not write updates/launch.json: "),
        "{err}"
    );
    assert_eq!(tree(data.path()), BTreeMap::new());

    fs::write(Layout::new(data.path()).updates(), b"a file").unwrap();
    for effect in [write(LaunchState::default()), Effect::RemoveJournal] {
        assert!(apply(data.path(), &[effect]).is_err());
    }
}

#[cfg(unix)]
#[test]
fn effects_never_reach_through_a_link() {
    use std::os::unix::fs::symlink;

    let data = tempfile::tempdir().unwrap();
    let layout = Layout::new(data.path());
    let elsewhere = Layout::new(data.path().join("elsewhere"));
    fs::create_dir_all(elsewhere.version_dir(&v("0.4.0"))).unwrap();
    fs::write(elsewhere.snapshot(&v("0.4.0")), snapshot_of("0.4.0")).unwrap();
    fs::write(layout.database(), live_database()).unwrap();

    // A linked `updates/` is refused outright.
    symlink("elsewhere/updates", layout.updates()).unwrap();
    let before = tree(data.path());
    for effect in [
        write(LaunchState::default()),
        Effect::RemoveSnapshot(v("0.4.0")),
        Effect::RemoveJournal,
        Effect::RestoreSnapshot(v("0.4.0")),
        Effect::Discard(v("0.4.0")),
    ] {
        assert!(
            apply(data.path(), std::slice::from_ref(&effect)).is_err(),
            "{effect}"
        );
    }
    assert_eq!(tree(data.path()), before);

    // A linked release directory: nothing in it is touched, and only the link is removed.
    fs::remove_file(layout.updates()).unwrap();
    fs::create_dir(layout.updates()).unwrap();
    symlink("../elsewhere/updates/0.4.0", layout.version_dir(&v("0.4.0"))).unwrap();
    apply(
        data.path(),
        &[
            Effect::RemoveSnapshot(v("0.4.0")),
            Effect::RestoreSnapshot(v("0.4.0")),
        ],
    )
    .unwrap();
    assert_eq!(tree(data.path()), {
        let mut expected = before.clone();
        expected.insert(PathBuf::from("updates"), Node::Dir);
        expected.insert(
            PathBuf::from("updates/0.4.0"),
            Node::Link(PathBuf::from("../elsewhere/updates/0.4.0")),
        );
        expected
    });
    apply(data.path(), &[Effect::Discard(v("0.4.0"))]).unwrap();
    assert!(fs::symlink_metadata(layout.version_dir(&v("0.4.0"))).is_err());
    assert!(fs::symlink_metadata(layout.failed_dir(&v("0.4.0"))).is_err());
    assert_eq!(
        fs::read(elsewhere.snapshot(&v("0.4.0"))).unwrap(),
        snapshot_of("0.4.0")
    );

    // A linked snapshot is not renamed in.
    fs::create_dir(layout.version_dir(&v("0.4.0"))).unwrap();
    symlink(elsewhere.snapshot(&v("0.4.0")), layout.snapshot(&v("0.4.0"))).unwrap();
    assert!(apply(data.path(), &[Effect::RestoreSnapshot(v("0.4.0"))]).is_err());
    assert_eq!(fs::read(layout.database()).unwrap(), live_database());
}

#[test]
fn observing_the_updates_directory() {
    let signer = Signer::new();
    let image = v(IMAGE);
    let observe_in = |data: &Path| observe(&Layout::new(data), &image, &signer.roots(), &host(IMAGE));

    let data = tempfile::tempdir().unwrap();
    assert_eq!(observe_in(data.path()), Disk::Absent);

    let layout = Layout::new(data.path());
    fs::write(layout.updates(), b"").unwrap();
    assert!(matches!(observe_in(data.path()), Disk::Unusable(reason) if reason.contains("not a directory")));
    fs::remove_file(layout.updates()).unwrap();

    fs::create_dir(layout.updates()).unwrap();
    for version in ["0.1.0", "0.3.0", "0.4.0"] {
        install(&layout, &signer, version, b"binary");
    }
    fs::write(layout.binary(&v("0.4.0")), b"BINARY").unwrap();
    fs::write(layout.snapshot(&v("0.4.0")), snapshot_of("0.4.0")).unwrap();
    fs::write(layout.snapshot(&v("0.1.0")), b"snapshot").unwrap();
    fs::write(layout.version_dir(&v("0.5.0")), b"a file").unwrap();
    fs::create_dir(layout.failed_dir(&v("0.6.0"))).unwrap();
    launch_state::write(&layout, &pending(Some("0.3.0"), "0.4.0", 1)).unwrap();
    assert_eq!(
        observe_in(data.path()),
        Disk::Present {
            state: Stored::V1(pending(Some("0.3.0"), "0.4.0", 1)),
            installed: vec![
                damaged(unchecked("0.1.0")),
                ok("0.3.0"),
                snap(bad("0.4.0")),
                Installed {
                    check: Err(DirProblem::NotADirectory),
                    ..ok("0.5.0")
                },
            ],
        }
    );

    fs::write(layout.launch_file(), b"{\"format\": 2}").unwrap();
    assert!(matches!(
        observe_in(data.path()),
        Disk::Present {
            state: Stored::NewerFormat(2),
            ..
        }
    ));
}
