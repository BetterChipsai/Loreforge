//! `DATA_DIR/updates/status.json`: what the server remembers about updates, for DMs (ADR-141).
//!
//! Unlike `launch.json` it is the server's own and may change with any version: no launcher reads
//! it. A file that can't be read counts as empty, and keys a version doesn't know are dropped
//! when it writes the file.
//!
//! ```json
//! { "lastResult": { "kind": "rolledBack", "from": "0.3.0", "to": "0.4.0", "at": 1764400000000,
//!                   "reason": "did_not_start" } }
//! ```
//!
//! `lastResult` is the outcome of the last update, until the next one: `kind` is `updated`,
//! `rolledBack` or `failed`; `from` is the version the update started from (`null` when that was
//! the image's binary and its version isn't known) and `to` the version it installed or tried to;
//! `at` is unix ms; `reason` says why a rollback or failure happened.

use std::io;

use serde::{Deserialize, Serialize};

use super::layout::{self, Layout, OpenProblem, STATUS_FILE};

/// The largest status file read.
pub const MAX_BYTES: usize = 64 * 1024;

/// What `status.json` holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_result: Option<LastResult>,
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

/// Records `result` as the last result, keeping the rest of the status.
pub fn record(layout: &Layout, result: LastResult) -> io::Result<()> {
    let mut status = read(layout);
    status.last_result = Some(result);
    write(layout, &status)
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
