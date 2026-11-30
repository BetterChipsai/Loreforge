//! `DATA_DIR/updates/launch.json`: which installed release the launcher starts, which one is on
//! trial, and the last rollback (ADR-141).
//!
//! **Format 1 is frozen.** The launcher is the image binary, so the one reading this file is often
//! older than the version that wrote it. Every version writes format 1 for as long as the image's
//! launcher reads only format 1, and a launcher that finds a higher format refuses to start
//! anything: only a newer image can read it.
//!
//! ```json
//! { "format": 1, "active": "0.3.0",
//!   "trial": { "version": "0.4.0", "from": "0.3.0", "attempts": 0, "deadlineSecs": 600, "startedAt": 0 },
//!   "rolledBack": { "version": "0.4.0", "to": "0.3.0", "at": 0, "reason": "did_not_start" } }
//! ```
//!
//! - `active` is the installed release that runs, and `null` the image binary. While a trial runs it
//!   stays the version the trial started from (`trial.from`).
//! - `trial` is a release started but not yet confirmed: `attempts` counts its starts, `deadlineSecs`
//!   is how long it has to confirm, `startedAt` when the install committed it (unix ms).
//! - `rolledBack` is the last trial that was undone, until a server has shown it to the DMs:
//!   `to` is the version restored (`null` the image binary), `reason` one of `did_not_start`,
//!   `unverified` and `exec_failed`.
//! - Every version is a release version ([`ReleaseVersion`]), never a path. Missing top-level keys
//!   read as `null`; inside `trial` and `rolledBack` every key is required. Unknown keys are ignored
//!   and not written back.
//! - A file that doesn't read as format 1 is [`Stored::Corrupt`]: the launcher rebuilds the state
//!   from the installed directories.
//! - A rollback under way is a `rolledBack` of the pending trial itself (its version, and `to` its
//!   `from`), recorded with the trial's attempts used up ([`LaunchState::rollback_under_way`]):
//!   only the launcher goes on from there. So a new trial is written with no `rolledBack`, which a
//!   server start has shown to DMs and cleared by then: an install doesn't start while one is
//!   there.
//! - The launcher takes a snapshot in a release's directory beside a lost state for a trial cut
//!   short, and restores it. So `launch.json` is written before anything else is put in
//!   `updates/` ([`init`]), and only a lost file can leave a snapshot without one. A state lost
//!   beside installed releases is the launcher's to rebuild from them: [`init`] never writes one
//!   there.

use std::fs;
use std::io;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use super::layout::{self, LAUNCH_FILE, Layout, OpenProblem, ReleaseVersion};

/// The format this launcher reads and writes.
pub const FORMAT: u64 = 1;
/// The largest state file read.
pub const MAX_BYTES: usize = 64 * 1024;

/// The launcher's state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchState {
    pub active: Option<ReleaseVersion>,
    pub trial: Option<Trial>,
    pub rolled_back: Option<RolledBack>,
}

impl LaunchState {
    /// The record of the pending trial's own rollback, once the launcher has started it: from then
    /// on only the launcher may act on this data directory, which finishes that rollback whatever
    /// it finds.
    pub fn rollback_under_way(&self) -> Option<&RolledBack> {
        let trial = self.trial.as_ref()?;
        self.rolled_back
            .as_ref()
            .filter(|record| record.version == trial.version && record.to == trial.from)
    }
}

/// A release started but not yet confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trial {
    pub version: ReleaseVersion,
    /// The version that installed it, `None` for the image binary. Always older than `version`.
    pub from: Option<ReleaseVersion>,
    /// How often the launcher has started it.
    pub attempts: u32,
    /// How long a start has to confirm before its watchdog ends it.
    pub deadline_secs: u64,
    /// When the install committed it, unix ms.
    pub started_at: i64,
}

/// The last trial that was undone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RolledBack {
    pub version: ReleaseVersion,
    /// The version restored, `None` for the image binary. Always older than `version`.
    pub to: Option<ReleaseVersion>,
    /// Unix ms.
    pub at: i64,
    pub reason: RollbackReason,
}

/// Why a trial was undone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RollbackReason {
    /// It used up its starts without confirming (it crashed, hung or failed its self-check).
    DidNotStart,
    /// Its directory no longer verified.
    Unverified,
    /// The launcher couldn't start its binary.
    ExecFailed,
}

/// What `launch.json` holds.
// Read once per start: the size of the format-1 variant doesn't matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stored {
    Missing,
    /// It exists but doesn't read as format 1.
    Corrupt(Corrupt),
    /// A newer launcher wrote it: only a newer image can start anything.
    NewerFormat(u64),
    V1(LaunchState),
}

/// Why `launch.json` doesn't read as format 1.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Corrupt {
    #[error("it is not a regular file")]
    NotAFile,
    #[error("it is larger than {MAX_BYTES} bytes")]
    TooLarge,
    #[error("it is not JSON of the expected shape (line {line}, column {column})")]
    Json { line: usize, column: usize },
    /// The state, a trial or a rollback is not a JSON object.
    #[error("it is not made of JSON objects")]
    NotAnObject,
    #[error("its `format` is not a whole number from 1 up")]
    Format,
    #[error("its trial doesn't start from an older version")]
    TrialFrom,
    #[error("its `active` is not the version its trial started from")]
    TrialActive,
    #[error("its rollback doesn't restore an older version")]
    RolledBackTo,
}

/// Reads `launch.json`. Only an error reading a file that is there is an error: then nothing can
/// be said about the state, not even that it is corrupt.
pub fn read(layout: &Layout) -> io::Result<Stored> {
    let file = match layout::open_regular(&layout.launch_file()) {
        Ok(file) => file,
        Err(OpenProblem::Missing) => return Ok(Stored::Missing),
        Err(OpenProblem::NotAFile) => return Ok(Stored::Corrupt(Corrupt::NotAFile)),
        Err(OpenProblem::Io(err)) => return Err(err),
    };
    let bytes = layout::read_up_to(file, MAX_BYTES)?;
    Ok(parse(&bytes))
}

/// Reads the bytes of a state file.
pub fn parse(bytes: &[u8]) -> Stored {
    if bytes.len() > MAX_BYTES {
        return Stored::Corrupt(Corrupt::TooLarge);
    }
    // serde would also read a struct from a JSON array: only objects are accepted.
    let value: Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(err) => return Stored::Corrupt(json_error(&err)),
    };
    if !value.is_object() {
        return Stored::Corrupt(Corrupt::NotAnObject);
    }
    // The format first, alone: a newer format may have any other shape.
    let envelope: Envelope = match serde_json::from_slice(bytes) {
        Ok(envelope) => envelope,
        Err(err) => return Stored::Corrupt(json_error(&err)),
    };
    match envelope.format {
        FORMAT => {}
        format if format > FORMAT => return Stored::NewerFormat(format),
        _ => return Stored::Corrupt(Corrupt::Format),
    }
    let object_or_null = |key: &str| {
        value
            .get(key)
            .is_none_or(|nested| nested.is_object() || nested.is_null())
    };
    if !object_or_null("trial") || !object_or_null("rolledBack") {
        return Stored::Corrupt(Corrupt::NotAnObject);
    }
    // Parsed again into the typed form, which also refuses a key given twice.
    match serde_json::from_slice::<WireV1>(bytes) {
        Ok(wire) => match validate(wire) {
            Ok(state) => Stored::V1(state),
            Err(corrupt) => Stored::Corrupt(corrupt),
        },
        Err(err) => Stored::Corrupt(json_error(&err)),
    }
}

/// The bytes of `state` in format 1, every key present.
pub fn encode(state: &LaunchState) -> Vec<u8> {
    let wire = WireV1 {
        format: FORMAT,
        active: state.active.clone(),
        trial: state.trial.as_ref().map(|trial| WireTrial {
            version: trial.version.clone(),
            from: trial.from.clone(),
            attempts: trial.attempts,
            deadline_secs: trial.deadline_secs,
            started_at: trial.started_at,
        }),
        rolled_back: state.rolled_back.as_ref().map(|rolled_back| WireRolledBack {
            version: rolled_back.version.clone(),
            to: rolled_back.to.clone(),
            at: rolled_back.at,
            reason: rolled_back.reason,
        }),
    };
    let mut bytes = serde_json::to_vec_pretty(&wire).expect("the launch state serializes");
    bytes.push(b'\n');
    bytes
}

/// Replaces `launch.json` with `state`, atomically ([`layout::write_atomic`]).
pub fn write(layout: &Layout, state: &LaunchState) -> io::Result<()> {
    layout::write_atomic(&layout.updates(), LAUNCH_FILE, &encode(state))
}

/// Makes `updates/` with a `launch.json` that holds no trial, unless there is one: what an install
/// does before it puts anything else in `updates/`. A snapshot it leaves behind when its commit
/// fails is then stale, and the launcher removes it, where beside no state at all it would be
/// taken for a trial cut short and restored over every edit made since (rule R3). Refuses an
/// `updates/` that is no directory, and one that holds an installed release's directory (a
/// snapshot included) but no state: the launcher of the next start rebuilds that state from the
/// directories ([`awaits_rebuild`]), where an empty one written now would drop the active release
/// it finds there.
pub fn init(layout: &Layout) -> io::Result<()> {
    let updates = layout.updates();
    match fs::create_dir(&updates) {
        Ok(()) => layout::sync_dir(layout.data_dir())?,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    if !layout::is_real_dir(&updates)? {
        return Err(io::Error::other(format!(
            "{} is not a directory (a symbolic link or a file)",
            updates.display()
        )));
    }
    if read(layout)? != Stored::Missing {
        return Ok(());
    }
    if awaits_rebuild(layout)? {
        return Err(io::Error::other(
            "launch.json is missing, but DATA_DIR/updates holds installed releases: the launcher of \
             the next start rebuilds it from them (and rolls back an update a database snapshot \
             belongs to)",
        ));
    }
    write(layout, &LaunchState::default())
}

/// Whether `updates/` holds an installed release's directory, which a missing state is rebuilt
/// from at the next start (rule R3): nothing but the launcher writes a state there.
pub fn awaits_rebuild(layout: &Layout) -> io::Result<bool> {
    let found = layout::scan(layout)
        .map_err(io::Error::other)?
        .unwrap_or_default();
    Ok(found.iter().any(|found| found.kind == layout::Kind::Directory))
}

#[derive(Deserialize)]
struct Envelope {
    format: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireV1 {
    format: u64,
    #[serde(default)]
    active: Option<ReleaseVersion>,
    #[serde(default)]
    trial: Option<WireTrial>,
    #[serde(default)]
    rolled_back: Option<WireRolledBack>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireTrial {
    version: ReleaseVersion,
    #[serde(deserialize_with = "nullable")]
    from: Option<ReleaseVersion>,
    attempts: u32,
    deadline_secs: u64,
    started_at: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireRolledBack {
    version: ReleaseVersion,
    #[serde(deserialize_with = "nullable")]
    to: Option<ReleaseVersion>,
    at: i64,
    reason: RollbackReason,
}

/// A required key that may be `null` (a plain `Option` field may also be left out).
fn nullable<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<ReleaseVersion>, D::Error> {
    Option::deserialize(deserializer)
}

fn json_error(err: &serde_json::Error) -> Corrupt {
    Corrupt::Json {
        line: err.line(),
        column: err.column(),
    }
}

fn validate(wire: WireV1) -> Result<LaunchState, Corrupt> {
    let trial = match wire.trial {
        None => None,
        Some(trial) => {
            if trial.from.as_ref().is_some_and(|from| *from >= trial.version) {
                return Err(Corrupt::TrialFrom);
            }
            if wire.active != trial.from {
                return Err(Corrupt::TrialActive);
            }
            Some(Trial {
                version: trial.version,
                from: trial.from,
                attempts: trial.attempts,
                deadline_secs: trial.deadline_secs,
                started_at: trial.started_at,
            })
        }
    };
    let rolled_back = match wire.rolled_back {
        None => None,
        Some(rolled_back) => {
            if rolled_back
                .to
                .as_ref()
                .is_some_and(|to| *to >= rolled_back.version)
            {
                return Err(Corrupt::RolledBackTo);
            }
            Some(RolledBack {
                version: rolled_back.version,
                to: rolled_back.to,
                at: rolled_back.at,
                reason: rolled_back.reason,
            })
        }
    };
    Ok(LaunchState {
        active: wire.active,
        trial,
        rolled_back,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use proptest::prelude::*;
    use serde_json::{Value, json};

    use super::*;

    fn v(text: &str) -> ReleaseVersion {
        ReleaseVersion::parse(text).unwrap()
    }

    fn full() -> LaunchState {
        LaunchState {
            active: Some(v("0.3.0")),
            trial: Some(Trial {
                version: v("0.4.0"),
                from: Some(v("0.3.0")),
                attempts: 1,
                deadline_secs: 600,
                started_at: 1_764_400_000_000,
            }),
            rolled_back: Some(RolledBack {
                version: v("0.3.1"),
                to: None,
                at: 1_764_300_000_000,
                reason: RollbackReason::ExecFailed,
            }),
        }
    }

    fn parse_value(value: &Value) -> Stored {
        parse(&serde_json::to_vec(value).unwrap())
    }

    #[test]
    fn the_state_is_written_in_format_1_with_every_key() {
        let written: Value = serde_json::from_slice(&encode(&full())).unwrap();
        assert_eq!(
            written,
            json!({
                "format": 1,
                "active": "0.3.0",
                "trial": {
                    "version": "0.4.0",
                    "from": "0.3.0",
                    "attempts": 1,
                    "deadlineSecs": 600,
                    "startedAt": 1_764_400_000_000_i64,
                },
                "rolledBack": {
                    "version": "0.3.1",
                    "to": null,
                    "at": 1_764_300_000_000_i64,
                    "reason": "exec_failed",
                },
            })
        );
        let empty = String::from_utf8(encode(&LaunchState::default())).unwrap();
        assert_eq!(
            empty,
            "{\n  \"format\": 1,\n  \"active\": null,\n  \"trial\": null,\n  \"rolledBack\": null\n}\n"
        );
        for reason in [
            (RollbackReason::DidNotStart, "did_not_start"),
            (RollbackReason::Unverified, "unverified"),
            (RollbackReason::ExecFailed, "exec_failed"),
        ] {
            assert_eq!(serde_json::to_value(reason.0).unwrap(), json!(reason.1));
        }
    }

    #[test]
    fn what_is_written_reads_back() {
        for state in [full(), LaunchState::default()] {
            assert_eq!(parse(&encode(&state)), Stored::V1(state));
        }
    }

    #[test]
    fn missing_top_level_keys_are_null_and_unknown_keys_are_ignored() {
        assert_eq!(
            parse_value(&json!({ "format": 1 })),
            Stored::V1(LaunchState::default())
        );
        assert_eq!(
            parse_value(&json!({ "format": 1, "active": "0.2.0", "later": [1, 2] })),
            Stored::V1(LaunchState {
                active: Some(v("0.2.0")),
                ..LaunchState::default()
            })
        );
    }

    #[test]
    fn a_newer_format_is_recognised_whatever_else_it_holds() {
        assert_eq!(parse_value(&json!({ "format": 2 })), Stored::NewerFormat(2));
        assert_eq!(
            parse_value(&json!({ "format": 7, "active": ["anything"], "trial": "else" })),
            Stored::NewerFormat(7)
        );
    }

    #[test]
    fn anything_else_is_corrupt() {
        let corrupt = |stored: Stored| matches!(stored, Stored::Corrupt(_));
        for bytes in [
            &b""[..],
            b"not json",
            b"{\"format\": 1",
            b"\xff\xfe",
            b"{\"format\": 1, \"format\": 1}",
            b"{\"format\": 1, \"active\": \"0.1.0\", \"active\": \"0.2.0\"}",
        ] {
            assert!(corrupt(parse(bytes)), "{bytes:?}");
        }
        for format in [json!(-1), json!("1"), json!(1.5), json!(null), json!(u64::MAX)] {
            let stored = parse_value(&json!({ "format": format }));
            if format == json!(u64::MAX) {
                assert_eq!(stored, Stored::NewerFormat(u64::MAX));
            } else {
                assert!(
                    matches!(stored, Stored::Corrupt(Corrupt::Json { .. })),
                    "{format}"
                );
            }
        }
        assert!(corrupt(parse_value(&json!({ "active": "0.1.0" }))));
        for not_objects in [
            json!([1]),
            json!(1),
            json!("x"),
            json!(null),
            json!({ "format": 1, "trial": ["0.4.0", null, 0, 600, 0] }),
            json!({ "format": 1, "rolledBack": ["0.4.0", null, 0, "unverified"] }),
            json!({ "format": 1, "trial": 1 }),
        ] {
            assert_eq!(
                parse_value(&not_objects),
                Stored::Corrupt(Corrupt::NotAnObject),
                "{not_objects}"
            );
        }
        assert_eq!(
            parse_value(&json!({ "format": 0 })),
            Stored::Corrupt(Corrupt::Format)
        );
    }

    /// No version in the file can be a path, or anything but a canonical release version.
    #[test]
    fn every_version_must_be_a_release_version() {
        let mut state: Value = serde_json::from_slice(&encode(&full())).unwrap();
        state["rolledBack"]["to"] = json!("0.3.0");
        assert!(matches!(parse_value(&state), Stored::V1(_)));
        for pointer in [
            "/active",
            "/trial/version",
            "/trial/from",
            "/rolledBack/version",
            "/rolledBack/to",
        ] {
            for bad in [
                "../x",
                "0.4",
                "v0.4.0",
                "0.4.0-rc.1",
                "0.4.0+x",
                "00.4.0",
                "",
                "/tmp",
            ] {
                let mut changed = state.clone();
                *changed.pointer_mut(pointer).unwrap() = json!(bad);
                assert!(
                    matches!(parse_value(&changed), Stored::Corrupt(Corrupt::Json { .. })),
                    "{pointer} = {bad:?}"
                );
            }
        }
    }

    #[test]
    fn trials_and_rollbacks_are_consistent() {
        let state: Value = serde_json::from_slice(&encode(&full())).unwrap();

        let mut same = state.clone();
        same["trial"]["from"] = json!("0.4.0");
        same["active"] = json!("0.4.0");
        assert_eq!(parse_value(&same), Stored::Corrupt(Corrupt::TrialFrom));
        let mut newer = same.clone();
        newer["trial"]["from"] = json!("0.5.0");
        newer["active"] = json!("0.5.0");
        assert_eq!(parse_value(&newer), Stored::Corrupt(Corrupt::TrialFrom));

        let mut other_active = state.clone();
        other_active["active"] = json!("0.2.0");
        assert_eq!(parse_value(&other_active), Stored::Corrupt(Corrupt::TrialActive));
        let mut no_active = state.clone();
        no_active["active"] = json!(null);
        assert_eq!(parse_value(&no_active), Stored::Corrupt(Corrupt::TrialActive));
        let mut from_image = state.clone();
        from_image["active"] = json!(null);
        from_image["trial"]["from"] = json!(null);
        assert!(matches!(parse_value(&from_image), Stored::V1(_)));

        let mut back_up = state.clone();
        back_up["rolledBack"]["to"] = json!("0.3.1");
        assert_eq!(parse_value(&back_up), Stored::Corrupt(Corrupt::RolledBackTo));
    }

    #[test]
    fn keys_inside_a_trial_or_rollback_are_required() {
        let state: Value = serde_json::from_slice(&encode(&full())).unwrap();
        for pointer in [
            ("trial", "version"),
            ("trial", "from"),
            ("trial", "attempts"),
            ("trial", "deadlineSecs"),
            ("trial", "startedAt"),
            ("rolledBack", "version"),
            ("rolledBack", "to"),
            ("rolledBack", "at"),
            ("rolledBack", "reason"),
        ] {
            let mut changed = state.clone();
            changed[pointer.0].as_object_mut().unwrap().remove(pointer.1);
            assert!(
                matches!(parse_value(&changed), Stored::Corrupt(Corrupt::Json { .. })),
                "{pointer:?}"
            );
        }
        let mut reason = state.clone();
        reason["rolledBack"]["reason"] = json!("crashed");
        assert!(matches!(
            parse_value(&reason),
            Stored::Corrupt(Corrupt::Json { .. })
        ));
        let mut attempts = state;
        attempts["trial"]["attempts"] = json!(-1);
        assert!(matches!(
            parse_value(&attempts),
            Stored::Corrupt(Corrupt::Json { .. })
        ));
    }

    #[test]
    fn a_file_over_the_cap_is_corrupt() {
        let mut bytes = encode(&LaunchState::default());
        bytes.resize(MAX_BYTES + 1, b' ');
        assert_eq!(parse(&bytes), Stored::Corrupt(Corrupt::TooLarge));
        bytes.truncate(MAX_BYTES);
        assert_eq!(parse(&bytes), Stored::V1(LaunchState::default()));
    }

    #[test]
    fn reading_and_writing_the_file() {
        let data = tempfile::tempdir().unwrap();
        let layout = Layout::new(data.path());
        std::fs::create_dir(layout.updates()).unwrap();
        assert_eq!(read(&layout).unwrap(), Stored::Missing);
        write(&layout, &full()).unwrap();
        assert_eq!(read(&layout).unwrap(), Stored::V1(full()));
        std::fs::write(layout.launch_file(), vec![b' '; MAX_BYTES * 3]).unwrap();
        assert_eq!(read(&layout).unwrap(), Stored::Corrupt(Corrupt::TooLarge));
        std::fs::remove_file(layout.launch_file()).unwrap();
        std::fs::create_dir(layout.launch_file()).unwrap();
        assert_eq!(read(&layout).unwrap(), Stored::Corrupt(Corrupt::NotAFile));
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_state_file_is_corrupt_and_writing_replaces_the_link() {
        let data = tempfile::tempdir().unwrap();
        let layout = Layout::new(data.path());
        std::fs::create_dir(layout.updates()).unwrap();
        let target = data.path().join("elsewhere.json");
        std::fs::write(&target, encode(&full())).unwrap();
        std::os::unix::fs::symlink(&target, layout.launch_file()).unwrap();
        assert_eq!(read(&layout).unwrap(), Stored::Corrupt(Corrupt::NotAFile));
        write(&layout, &LaunchState::default()).unwrap();
        assert_eq!(read(&layout).unwrap(), Stored::V1(LaunchState::default()));
        assert_eq!(
            std::fs::read(&target).unwrap(),
            encode(&full()),
            "the link's target is untouched"
        );
    }

    #[test]
    fn a_rollback_is_under_way_only_for_the_pending_trial_itself() {
        let record = |version: &str, to: Option<&str>| RolledBack {
            version: v(version),
            to: to.map(v),
            at: 1,
            reason: RollbackReason::DidNotStart,
        };
        let mut state = full();
        assert_eq!(state.rollback_under_way(), None, "another trial's");
        state.rolled_back = Some(record("0.4.0", None));
        assert_eq!(state.rollback_under_way(), None, "restoring another version");
        state.rolled_back = Some(record("0.4.0", Some("0.3.0")));
        assert_eq!(state.rollback_under_way(), state.rolled_back.as_ref());
        state.trial = None;
        assert_eq!(state.rollback_under_way(), None, "no trial");
    }

    #[test]
    fn init_writes_a_state_before_anything_else_is_in_updates() {
        let data = tempfile::tempdir().unwrap();
        let layout = Layout::new(data.path());
        init(&layout).unwrap();
        assert_eq!(read(&layout).unwrap(), Stored::V1(LaunchState::default()));

        // A state that is there stays, whatever it holds.
        write(&layout, &full()).unwrap();
        init(&layout).unwrap();
        assert_eq!(read(&layout).unwrap(), Stored::V1(full()));
        std::fs::write(layout.launch_file(), b"{").unwrap();
        init(&layout).unwrap();
        assert!(matches!(read(&layout).unwrap(), Stored::Corrupt(_)));

        // A snapshot beside a lost state is the launcher's to settle, and so is an installed
        // release: the launcher rebuilds the state from it, where an empty one would drop it.
        std::fs::remove_file(layout.launch_file()).unwrap();
        let version = v("0.4.0");
        std::fs::create_dir(layout.version_dir(&version)).unwrap();
        std::fs::write(layout.snapshot(&version), b"a snapshot").unwrap();
        assert!(awaits_rebuild(&layout).unwrap());
        assert!(init(&layout).is_err());
        assert_eq!(read(&layout).unwrap(), Stored::Missing);
        std::fs::remove_file(layout.snapshot(&version)).unwrap();
        assert!(awaits_rebuild(&layout).unwrap());
        assert!(init(&layout).is_err());
        assert_eq!(read(&layout).unwrap(), Stored::Missing);
        // Other entries named like a release are no installed release.
        std::fs::remove_dir(layout.version_dir(&version)).unwrap();
        std::fs::write(layout.version_dir(&version), b"a file").unwrap();
        assert!(!awaits_rebuild(&layout).unwrap());
        init(&layout).unwrap();
        assert_eq!(read(&layout).unwrap(), Stored::V1(LaunchState::default()));

        // Something else in the place of `updates/`.
        let data = tempfile::tempdir().unwrap();
        let layout = Layout::new(data.path());
        std::fs::write(layout.updates(), b"a file").unwrap();
        assert!(init(&layout).is_err());
    }

    fn version() -> impl Strategy<Value = ReleaseVersion> {
        (0..3_u64, 0..12_u64, 0..3_u64).prop_map(|(a, b, c)| ReleaseVersion::new(a, b, c))
    }

    fn reason() -> impl Strategy<Value = RollbackReason> {
        prop_oneof![
            Just(RollbackReason::DidNotStart),
            Just(RollbackReason::Unverified),
            Just(RollbackReason::ExecFailed),
        ]
    }

    /// Valid states: a trial starts from `active`, which is older; a rollback restores an older one.
    fn state() -> impl Strategy<Value = LaunchState> {
        let trial = (
            version(),
            version(),
            any::<bool>(),
            any::<u32>(),
            any::<u64>(),
            any::<i64>(),
        );
        let rolled_back = (version(), version(), any::<bool>(), any::<i64>(), reason());
        (
            prop::option::of(version()),
            prop::option::of(trial),
            prop::option::of(rolled_back),
        )
            .prop_map(|(active, trial, rolled_back)| {
                let trial = trial.and_then(|(a, b, from_image, attempts, deadline_secs, started_at)| {
                    let (from, version) = if a < b { (a, b) } else { (b, a) };
                    (from != version).then(|| Trial {
                        version,
                        from: (!from_image).then_some(from),
                        attempts,
                        deadline_secs,
                        started_at,
                    })
                });
                let rolled_back = rolled_back.and_then(|(a, b, to_image, at, reason)| {
                    let (to, version) = if a < b { (a, b) } else { (b, a) };
                    (to != version).then(|| RolledBack {
                        version,
                        to: (!to_image).then_some(to),
                        at,
                        reason,
                    })
                });
                let active = match &trial {
                    Some(trial) => trial.from.clone(),
                    None => active,
                };
                LaunchState {
                    active,
                    trial,
                    rolled_back,
                }
            })
    }

    proptest! {
        #[test]
        fn every_valid_state_reads_back(state in state()) {
            prop_assert_eq!(parse(&encode(&state)), Stored::V1(state));
        }

        /// Any bytes read as some state without a panic, and a state read as format 1 is valid.
        #[test]
        fn any_bytes_read_without_panicking(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
            if let Stored::V1(state) = parse(&bytes) {
                prop_assert_eq!(parse(&encode(&state)), Stored::V1(state));
            }
        }
    }
}
