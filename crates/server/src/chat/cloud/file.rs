//! The cloud key and its settings: `DATA_DIR/assistant-cloud.json`, mode 0600 (ADR-155).
//!
//! Written like the Sourcebooks token: a `*.partial` file made with `create_new`, synced, then
//! renamed over the real one, so a crash leaves either the old file or the new, never half of
//! one. A leftover partial (which holds a key too) is removed at startup, before anything is served,
//! and by the next write or remove (both run under the DM write lock); a read never touches it, since
//! it may be a write's partial in flight. The
//! file is in no backup and no export: those carry the database and the assets only. A copy of the
//! whole data directory does carry it.
//!
//! A damaged file is an error, never silently replaced: the DM sees it and decides.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{CloudFile, CloudKey, DAILY_TOKEN_CEILING_RANGE, FileError, key_hint, valid_key, valid_model};

/// The file's name in the data directory.
pub const FILE: &str = "assistant-cloud.json";
const PARTIAL: &str = "assistant-cloud.json.partial";
/// The file may hold no more than this: a key and a few settings.
const MAX_BYTES: u64 = 16 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stored {
    v: u32,
    key: String,
    #[serde(default)]
    hint: String,
    model: String,
    include_sourcebooks: bool,
    daily_token_ceiling: u32,
    acknowledged_at: i64,
}

fn path_in(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE)
}

/// Removes a partial file left by a crash. Call it only before the server serves, or under the
/// write lock: a read never does, since the partial may belong to a write in flight.
pub fn remove_stale_partial(data_dir: &Path) {
    remove_partial(data_dir);
}

fn remove_partial(data_dir: &Path) {
    // A partial left by a crash holds a key: it goes. Nothing to say if there is none.
    if let Err(err) = fs::remove_file(data_dir.join(PARTIAL))
        && err.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(error = %err.kind(), "a leftover cloud key file could not be removed");
    }
}

/// The file's content, or `None` when there is none. Leaves any partial file alone.
pub fn read(data_dir: &Path) -> Result<Option<CloudFile>, FileError> {
    let path = path_in(data_dir);
    let meta = match fs::metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(FileError::Io),
    };
    if meta.len() > MAX_BYTES {
        return Err(FileError::Damaged);
    }
    let bytes = fs::read(&path).map_err(|_| FileError::Io)?;
    let stored: Stored = serde_json::from_slice(&bytes).map_err(|_| FileError::Damaged)?;
    if stored.v != 1
        || !valid_key(&stored.key)
        || !valid_model(&stored.model)
        || !DAILY_TOKEN_CEILING_RANGE.contains(&stored.daily_token_ceiling)
    {
        return Err(FileError::Damaged);
    }
    Ok(Some(CloudFile {
        // The hint is derived again: the file's copy is never trusted.
        hint: key_hint(&stored.key),
        key: CloudKey::new(stored.key),
        model: stored.model,
        include_sourcebooks: stored.include_sourcebooks,
        daily_token_ceiling: stored.daily_token_ceiling,
        acknowledged_at: stored.acknowledged_at,
    }))
}

/// Stores the file: partial, synced, renamed. Mode 0600 from the first byte.
pub fn write(data_dir: &Path, file: &CloudFile) -> Result<(), FileError> {
    remove_partial(data_dir);
    let stored = Stored {
        v: 1,
        key: file.key.expose().to_owned(),
        hint: key_hint(file.key.expose()),
        model: file.model.clone(),
        include_sourcebooks: file.include_sourcebooks,
        daily_token_ceiling: file.daily_token_ceiling,
        acknowledged_at: file.acknowledged_at,
    };
    let bytes = serde_json::to_vec(&stored).map_err(|_| FileError::Io)?;
    let partial = data_dir.join(PARTIAL);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut out = options.open(&partial)?;
        out.write_all(&bytes)?;
        out.write_all(b"\n")?;
        out.sync_all()?;
        drop(out);
        fs::rename(&partial, path_in(data_dir))
    })();
    if let Err(err) = result {
        tracing::error!(error = %err.kind(), "the cloud key file could not be written");
        remove_partial(data_dir);
        return Err(FileError::Io);
    }
    Ok(())
}

/// Removes the file; no file is fine.
pub fn remove(data_dir: &Path) -> Result<(), FileError> {
    remove_partial(data_dir);
    match fs::remove_file(path_in(data_dir)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => {
            tracing::error!(error = %err.kind(), "the cloud key file could not be removed");
            Err(FileError::Io)
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn file() -> CloudFile {
        CloudFile {
            key: CloudKey::new("sk-ant-0123456789abcdefghij"),
            hint: "ghij".to_owned(),
            model: "claude-opus-5-5".to_owned(),
            include_sourcebooks: true,
            daily_token_ceiling: 123_456,
            acknowledged_at: 42,
        }
    }

    #[test]
    fn a_written_file_reads_back_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), Ok(None));
        write(dir.path(), &file()).unwrap();
        assert_eq!(read(dir.path()).unwrap(), Some(file()));
        assert!(!dir.path().join(PARTIAL).exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(path_in(dir.path())).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Writing again replaces it.
        let mut other = file();
        other.model = "claude-sonnet-5-5".to_owned();
        write(dir.path(), &other).unwrap();
        assert_eq!(read(dir.path()).unwrap(), Some(other));
        remove(dir.path()).unwrap();
        remove(dir.path()).unwrap();
        assert_eq!(read(dir.path()), Ok(None));
    }

    #[test]
    fn a_damaged_file_is_an_error_and_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        for text in [
            "not json",
            r#"{"v":2,"key":"sk-ant-0123456789abcdefghij","model":"claude-opus-5-5","includeSourcebooks":false,"dailyTokenCeiling":100000,"acknowledgedAt":1}"#,
            r#"{"v":1,"key":"short","model":"claude-opus-5-5","includeSourcebooks":false,"dailyTokenCeiling":100000,"acknowledgedAt":1}"#,
            r#"{"v":1,"key":"sk-ant-0123456789abcdefghij","model":"gpt","includeSourcebooks":false,"dailyTokenCeiling":100000,"acknowledgedAt":1}"#,
            r#"{"v":1,"key":"sk-ant-0123456789abcdefghij","model":"claude-opus-5-5","includeSourcebooks":false,"dailyTokenCeiling":1,"acknowledgedAt":1}"#,
        ] {
            fs::write(path_in(dir.path()), text).unwrap();
            assert_eq!(read(dir.path()), Err(FileError::Damaged), "{text}");
            assert_eq!(fs::read_to_string(path_in(dir.path())).unwrap(), text);
        }
    }

    #[test]
    fn a_read_leaves_a_partial_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(PARTIAL), "sk-ant-in-flight").unwrap();
        assert_eq!(read(dir.path()), Ok(None));
        assert_eq!(
            fs::read_to_string(dir.path().join(PARTIAL)).unwrap(),
            "sk-ant-in-flight"
        );
    }

    #[test]
    fn a_leftover_partial_file_is_removed_at_startup_and_by_write_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        for action in 0..3 {
            fs::write(dir.path().join(PARTIAL), "sk-ant-leftover").unwrap();
            match action {
                0 => remove_stale_partial(dir.path()),
                1 => write(dir.path(), &file()).unwrap(),
                _ => remove(dir.path()).unwrap(),
            }
            assert!(!dir.path().join(PARTIAL).exists());
        }
    }
}
