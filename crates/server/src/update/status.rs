//! `DATA_DIR/updates/status.json`: what the server remembers about updates, for DMs (ADR-139,
//! ADR-141).
//!
//! Unlike `launch.json` it is the server's own and may change with any version: no launcher reads
//! it. A file that can't be read counts as empty, a key that can't be read counts as missing (the
//! others stay), and keys a version doesn't know are dropped when it writes the file.
//!
//! ```json
//! { "lastResult": { "kind": "rolledBack", "from": "0.3.0", "to": "0.4.0", "at": 1764400000000,
//!                   "reason": "did_not_start" },
//!   "lastCheck": { "at": 1764400000000, "outcome": "available" },
//!   "available": { "version": "0.4.0", "tag": "v0.4.0", "publishedAt": 1764300000000,
//!                  "notes": "…", "runtime": "debian-trixie.1", "requiresLauncher": 1,
//!                  "sourcebooksContract": 1, "imageRequired": { "base": null, "rag": null },
//!                  "assets": [ … ] },
//!   "latest": { "url": "https://api.github.com/repos/BetterChipsai/Loreforge/releases/latest",
//!               "etag": "W/\"…\"", "tag": "v0.4.0" },
//!   "nextCheckAt": 1764486400000,
//!   "pending": { "version": "0.4.0", "from": "0.3.0", "step": "download", "startedAt": 1764400000000 } }
//! ```
//!
//! - `lastResult` is the outcome of the last update, until the next one: `kind` is `updated`,
//!   `rolledBack` or `failed`; `from` is the version the update started from (`null` when that was
//!   the image's binary and its version isn't known) and `to` the version it installed or tried
//!   to; `at` is unix ms; `reason` says why a rollback or failure happened.
//! - `lastCheck` is the last check of GitHub: when, and its outcome (`upToDate`, `available`,
//!   `unavailable`, `rateLimited` or `unverified`).
//! - `available` is the newer release that check found, as its signed manifest lists it
//!   ([`Manifest::to_stored`](super::manifest::Manifest::to_stored)), or `{"version", "newerFormat":
//!   true}` for a release whose manifest only a newer image reads. Shown to DMs, never installed
//!   from: an install fetches and verifies the manifest again.
//! - `latest` is what GitHub's API answered last at `url`: its `ETag`, sent back as
//!   `If-None-Match`, and the tag it named (`null` when it named no usable release), which a `304
//!   Not Modified` stands for.
//! - `nextCheckAt` is when the daily check (`UPDATE_CHECK=daily`) is due next, unix ms, so a
//!   restart doesn't check again at once.
//! - `pending` is the install running now ([`super::apply`]): the version it installs, the version
//!   the server ran when it started (known also for the image's binary), its step and when it
//!   started. Any result recorded for that version settles it ([`record`]), and gets its `from`
//!   from it when it has none: a trial from the image's binary knows no `from` of its own. One
//!   still there at a server start belongs to a server that stopped during its install, which
//!   [`super::trial::reconcile`] records as `failed` (`interrupted`), or as `updated` when its
//!   version is the active release by then.

use std::io;

use loreforge_domain::admin::UpdateJobStep;
use serde::{Deserialize, Serialize};

use super::layout::{self, Layout, OpenProblem, STATUS_FILE};

/// The largest status file read.
pub const MAX_BYTES: usize = 64 * 1024;

/// What `status.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_result: Option<LastResult>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_check: Option<LastCheck>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub available: Option<Available>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub latest: Option<Latest>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub next_check_at: Option<i64>,
    #[serde(
        default,
        deserialize_with = "lenient",
        skip_serializing_if = "Option::is_none"
    )]
    pub pending: Option<Pending>,
}

/// An install that runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    /// The version it installs.
    pub version: String,
    /// The version the server ran when the install started, which it knows also as the image's
    /// binary (`None` only from a version that didn't).
    pub from: Option<String>,
    pub step: UpdateJobStep,
    /// Unix ms.
    pub started_at: i64,
}

/// A key read as missing when its value doesn't read, so one bad key doesn't cost the others.
fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// The last check of GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastCheck {
    /// Unix ms.
    pub at: i64,
    pub outcome: CheckOutcome,
}

/// What a check of GitHub came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckOutcome {
    UpToDate,
    Available,
    Unavailable,
    RateLimited,
    Unverified,
}

/// A newer release a check found and verified.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "serde_json::Value", into = "serde_json::Value")]
pub enum Available {
    /// Its manifest's fields, as [`Manifest::to_stored`](super::manifest::Manifest::to_stored)
    /// wrote them.
    Release(serde_json::Value),
    /// Its manifest is of a format only a newer image reads: the release needs that image.
    /// Stored as `{"version", "newerFormat": true}`.
    NewerFormat { version: String },
}

impl From<serde_json::Value> for Available {
    fn from(value: serde_json::Value) -> Self {
        match (value.get("newerFormat"), value.get("version")) {
            (Some(serde_json::Value::Bool(true)), Some(serde_json::Value::String(version))) => {
                Self::NewerFormat {
                    version: version.clone(),
                }
            }
            _ => Self::Release(value),
        }
    }
}

impl From<Available> for serde_json::Value {
    fn from(available: Available) -> Self {
        match available {
            Available::Release(value) => value,
            Available::NewerFormat { version } => {
                serde_json::json!({ "version": version, "newerFormat": true })
            }
        }
    }
}

/// What GitHub's API answered last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Latest {
    /// The address asked: an answer elsewhere says nothing about this one.
    pub url: String,
    /// The answer's `ETag`.
    pub etag: String,
    /// The release tag it named, `None` when it named no release this version uses.
    pub tag: Option<String>,
}

/// The outcome of the last update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastResult {
    pub kind: ResultKind,
    /// The version the update started from, `None` for the image's binary when its version isn't
    /// known.
    pub from: Option<String>,
    /// The version the update installed, or tried to.
    pub to: String,
    /// Unix ms.
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// How an update ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResultKind {
    /// The new version confirmed its trial and runs.
    Updated,
    /// The new version didn't confirm, and the launcher restored the version before it.
    RolledBack,
    /// The install stopped before the new version was started.
    Failed,
}

/// Reads `status.json`. A missing file is an empty status; so is one that can't be read, with a
/// warning: nothing in it is needed to run.
pub fn read(layout: &Layout) -> Status {
    let path = layout.status_file();
    let bytes = match layout::open_regular(&path) {
        Ok(file) => layout::read_up_to(file, MAX_BYTES),
        Err(OpenProblem::Missing) => return Status::default(),
        Err(OpenProblem::NotAFile) => Err(io::Error::other("it is not a regular file")),
        Err(OpenProblem::Io(err)) => Err(err),
    };
    let parsed = bytes.and_then(|bytes| {
        if bytes.len() > MAX_BYTES {
            return Err(io::Error::other(format!("it is larger than {MAX_BYTES} bytes")));
        }
        serde_json::from_slice(&bytes).map_err(io::Error::other)
    });
    parsed.unwrap_or_else(|err| {
        tracing::warn!(path = %path.display(), error = %err, "the update status can't be read; starting a new one");
        Status::default()
    })
}

/// Replaces `status.json` with `status`, atomically.
pub fn write(layout: &Layout, status: &Status) -> io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(status).map_err(io::Error::other)?;
    bytes.push(b'\n');
    layout::write_atomic(&layout.updates(), STATUS_FILE, &bytes)
}

/// Records `result` as the last result, keeping the rest of the status. It settles an install of
/// the same version that was pending.
pub fn record(layout: &Layout, result: LastResult) -> io::Result<()> {
    let mut status = read(layout);
    settle(&mut status, result);
    write(layout, &status)
}

/// Makes `result` the last result of `status`, and drops a pending install of its version. A result
/// that doesn't know the version the update started from takes it from that install, which does:
/// the launcher's state names only installed releases, so a trial from the image's binary has no
/// `from` of its own.
pub fn settle(status: &mut Status, mut result: LastResult) {
    if let Some(pending) = status.pending.take_if(|pending| pending.version == result.to)
        && result.from.is_none()
    {
        result.from = pending.from;
    }
    status.last_result = Some(result);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    fn rolled_back() -> LastResult {
        LastResult {
            kind: ResultKind::RolledBack,
            from: Some("0.3.0".to_owned()),
            to: "0.4.0".to_owned(),
            at: 1_764_400_000_000,
            reason: Some("did_not_start".to_owned()),
        }
    }

    #[test]
    fn the_status_round_trips_in_its_documented_shape() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path());
        std::fs::create_dir(layout.updates()).unwrap();
        assert_eq!(read(&layout), Status::default());

        record(&layout, rolled_back()).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(layout.status_file()).unwrap()).unwrap();
        assert_eq!(
            written,
            json!({"lastResult": {"kind": "rolledBack", "from": "0.3.0", "to": "0.4.0",
                                  "at": 1_764_400_000_000_i64, "reason": "did_not_start"}})
        );
        assert_eq!(read(&layout).last_result, Some(rolled_back()));

        let updated = LastResult {
            kind: ResultKind::Updated,
            from: None,
            to: "0.4.0".to_owned(),
            at: 1,
            reason: None,
        };
        record(&layout, updated.clone()).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(layout.status_file()).unwrap()).unwrap();
        assert_eq!(
            written,
            json!({"lastResult": {"kind": "updated", "from": null, "to": "0.4.0", "at": 1}})
        );
        assert_eq!(read(&layout).last_result, Some(updated));
    }

    #[test]
    fn what_a_check_found_round_trips_beside_the_last_result() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path());
        std::fs::create_dir(layout.updates()).unwrap();
        let status = Status {
            last_result: Some(rolled_back()),
            last_check: Some(LastCheck {
                at: 5,
                outcome: CheckOutcome::RateLimited,
            }),
            available: Some(Available::Release(json!({"version": "0.4.0", "tag": "v0.4.0"}))),
            latest: Some(Latest {
                url: "https://api.github.com/repos/BetterChipsai/Loreforge/releases/latest".to_owned(),
                etag: "W/\"abc\"".to_owned(),
                tag: None,
            }),
            next_check_at: Some(7),
            pending: Some(Pending {
                version: "0.4.0".to_owned(),
                from: None,
                step: UpdateJobStep::Download,
                started_at: 3,
            }),
        };
        write(&layout, &status).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(layout.status_file()).unwrap()).unwrap();
        assert_eq!(written["lastCheck"], json!({"at": 5, "outcome": "rateLimited"}));
        assert_eq!(written["available"], json!({"version": "0.4.0", "tag": "v0.4.0"}));
        assert_eq!(written["latest"]["tag"], json!(null));
        assert_eq!(written["nextCheckAt"], json!(7));
        assert_eq!(
            written["pending"],
            json!({"version": "0.4.0", "from": null, "step": "download", "startedAt": 3})
        );
        assert_eq!(read(&layout), status);

        // A release whose manifest only a newer image reads.
        let newer = Status {
            available: Some(Available::NewerFormat {
                version: "2.0.0".to_owned(),
            }),
            ..Status::default()
        };
        write(&layout, &newer).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(layout.status_file()).unwrap()).unwrap();
        assert_eq!(
            written,
            json!({"available": {"version": "2.0.0", "newerFormat": true}})
        );
        assert_eq!(read(&layout), newer);

        // Recording a result keeps what a check found, and an install of another version.
        let other = Status {
            pending: Some(Pending {
                version: "0.5.0".to_owned(),
                ..status.pending.clone().unwrap()
            }),
            ..status.clone()
        };
        write(&layout, &other).unwrap();
        record(&layout, rolled_back()).unwrap();
        assert_eq!(read(&layout), other);
        // A result for the version an install was pending for settles it.
        write(&layout, &status).unwrap();
        record(&layout, rolled_back()).unwrap();
        assert_eq!(
            read(&layout),
            Status {
                pending: None,
                ..status
            }
        );
    }

    #[test]
    fn a_result_without_a_from_takes_it_from_the_install_it_settles() {
        let pending = |version: &str| Pending {
            version: version.to_owned(),
            from: Some("0.2.0".to_owned()),
            step: UpdateJobStep::Restart,
            started_at: 3,
        };
        // A trial from the image's binary confirms: the install knew the version it ran.
        let updated = LastResult {
            kind: ResultKind::Updated,
            from: None,
            to: "0.3.0".to_owned(),
            at: 5,
            reason: None,
        };
        let mut status = Status {
            pending: Some(pending("0.3.0")),
            ..Status::default()
        };
        settle(&mut status, updated.clone());
        assert_eq!(status.pending, None);
        assert_eq!(status.last_result.unwrap().from.as_deref(), Some("0.2.0"));
        // A result that knows its own keeps it.
        let mut status = Status {
            pending: Some(pending("0.3.0")),
            ..Status::default()
        };
        settle(&mut status, rolled_back_to("0.3.0", Some("0.2.1")));
        assert_eq!(status.last_result.unwrap().from.as_deref(), Some("0.2.1"));
        // Another version's install neither settles nor lends it.
        let mut status = Status {
            pending: Some(pending("0.4.0")),
            ..Status::default()
        };
        settle(&mut status, updated.clone());
        assert_eq!(status.pending, Some(pending("0.4.0")));
        assert_eq!(status.last_result, Some(updated));
    }

    fn rolled_back_to(to: &str, from: Option<&str>) -> LastResult {
        LastResult {
            from: from.map(ToOwned::to_owned),
            to: to.to_owned(),
            ..rolled_back()
        }
    }

    #[test]
    fn a_key_that_cannot_be_read_costs_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path());
        std::fs::create_dir(layout.updates()).unwrap();
        std::fs::write(
            layout.status_file(),
            serde_json::to_vec(&json!({
                "lastResult": {"kind": "updated", "from": null, "to": "0.4.0", "at": 1},
                "lastCheck": {"at": "yesterday", "outcome": "upToDate"},
                "latest": {"url": 3},
                "nextCheckAt": "soon",
                "available": {"version": "0.5.0"},
            }))
            .unwrap(),
        )
        .unwrap();
        let read_back = read(&layout);
        assert_eq!(read_back.last_result.unwrap().to, "0.4.0");
        assert_eq!(
            (read_back.last_check, read_back.latest, read_back.next_check_at),
            (None, None, None)
        );
        // `available` is only read as a manifest when it is shown.
        assert_eq!(
            read_back.available,
            Some(Available::Release(json!({"version": "0.5.0"})))
        );

        // A last result only a later version reads (a kind of its own) costs only itself too.
        std::fs::write(
            layout.status_file(),
            serde_json::to_vec(&json!({
                "lastResult": {"kind": "cancelled", "from": "0.4.0", "to": "0.5.0", "at": 1},
                "lastCheck": {"at": 5, "outcome": "upToDate"},
                "nextCheckAt": 7,
            }))
            .unwrap(),
        )
        .unwrap();
        let read_back = read(&layout);
        assert_eq!(read_back.last_result, None);
        assert_eq!(
            read_back.last_check,
            Some(LastCheck {
                at: 5,
                outcome: CheckOutcome::UpToDate
            })
        );
        assert_eq!(read_back.next_check_at, Some(7));
    }

    /// The largest release a check can remember, with the rest of the status, stays under the cap
    /// a status is read with.
    #[test]
    fn the_largest_status_fits_its_cap() {
        let quotes = "\"".repeat(super::super::manifest::MAX_IMAGE_REASON_BYTES);
        let asset = |target: &str, variant: &str| {
            json!({"target": target, "variant": variant, "file": "f".repeat(128),
                   "size": u64::MAX, "sha256": "a".repeat(64),
                   "binarySize": u64::MAX, "binarySha256": "b".repeat(64)})
        };
        let release = json!({
            "version": "18446744073709551615.18446744073709551615.18446744073709551615",
            "tag": "v18446744073709551615.18446744073709551615.18446744073709551615",
            "publishedAt": i64::MAX,
            // Tabs, written as `\t`, take twice their bytes.
            "notes": "\t".repeat(super::super::manifest::MAX_NOTES_BYTES),
            "runtime": "r".repeat(64),
            "requiresLauncher": u32::MAX,
            "sourcebooksContract": u32::MAX,
            "imageRequired": {"base": quotes, "rag": quotes},
            "assets": [asset("x86_64-linux-gnu", "base"), asset("x86_64-linux-gnu", "rag"),
                       asset("aarch64-linux-gnu", "base"), asset("aarch64-linux-gnu", "rag")],
        });
        let status = Status {
            last_result: Some(LastResult {
                reason: Some("r".repeat(256)),
                ..rolled_back()
            }),
            last_check: Some(LastCheck {
                at: i64::MAX,
                outcome: CheckOutcome::Unverified,
            }),
            available: Some(Available::Release(release)),
            latest: Some(Latest {
                url: "u".repeat(256),
                etag: "\"".repeat(512),
                tag: Some("v18446744073709551615.18446744073709551615.18446744073709551615".to_owned()),
            }),
            next_check_at: Some(i64::MAX),
            pending: Some(Pending {
                version: "18446744073709551615.18446744073709551615.18446744073709551615".to_owned(),
                from: Some("18446744073709551615.18446744073709551615.18446744073709551614".to_owned()),
                step: UpdateJobStep::Restart,
                started_at: i64::MAX,
            }),
        };
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path());
        std::fs::create_dir(layout.updates()).unwrap();
        write(&layout, &status).unwrap();
        let size = std::fs::metadata(layout.status_file()).unwrap().len();
        assert!(size < MAX_BYTES as u64 * 3 / 4, "{size} bytes");
        assert_eq!(read(&layout), status);
    }

    #[test]
    fn a_last_result_only_a_later_version_reads_keeps_the_pending_install() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path());
        std::fs::create_dir(layout.updates()).unwrap();
        std::fs::write(
            layout.status_file(),
            serde_json::to_vec(&json!({
                "lastResult": {"kind": "cancelled", "from": "0.4.0", "to": "0.5.0", "at": 1},
                "pending": {"version": "0.6.0", "from": "0.4.0", "step": "test", "startedAt": 3},
            }))
            .unwrap(),
        )
        .unwrap();
        let read_back = read(&layout);
        assert_eq!(read_back.last_result, None);
        assert_eq!(read_back.pending.unwrap().version, "0.6.0");
    }

    #[test]
    fn a_status_that_cannot_be_read_counts_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let layout = Layout::new(dir.path());
        std::fs::create_dir(layout.updates()).unwrap();
        for bad in [
            b"not json".to_vec(),
            b"[]".to_vec(),
            br#"{"lastResult": {"kind": "exploded", "to": "1.0.0", "at": 1}}"#.to_vec(),
            vec![b' '; MAX_BYTES + 1],
        ] {
            std::fs::write(layout.status_file(), &bad).unwrap();
            assert_eq!(read(&layout), Status::default());
        }
        // Unknown keys are ignored.
        std::fs::write(
            layout.status_file(),
            br#"{"lastResult": {"kind": "failed", "from": "1.0.0", "to": "1.1.0", "at": 2, "reason": "x", "extra": 1}, "later": true}"#,
        )
        .unwrap();
        assert_eq!(read(&layout).last_result.unwrap().kind, ResultKind::Failed);

        std::fs::remove_file(layout.status_file()).unwrap();
        std::fs::create_dir(layout.status_file()).unwrap();
        assert_eq!(read(&layout), Status::default());
    }
}
