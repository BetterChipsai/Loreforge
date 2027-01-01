//! The bot's token: `DATA_DIR/discord-recorder.json`, mode 0600 (ADR-165).
//!
//! Kept like the cloud model's key ([`crate::chat::cloud`]): written to a `*.partial` file made
//! with `create_new`, synced, then renamed over the real one. A partial left by a crash holds a
//! token too; it is removed at startup, before anything is served, and by the next write or remove.
//! The file is in no backup and no export: those carry the database and the assets only. A damaged
//! file is an error, never silently replaced.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::Path;

use loreforge_recorder::Token;
use serde::{Deserialize, Serialize};

/// The file's name in the data directory.
pub const FILE: &str = "discord-recorder.json";
const PARTIAL: &str = "discord-recorder.json.partial";
const MAX_BYTES: u64 = 4 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    v: u32,
    token: String,
}

/// Why the saved token can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    #[error("the file of the Discord bot's token can't be read or written")]
    Io,
    #[error("the file of the Discord bot's token is damaged")]
    Damaged,
}

/// Removes a partial file left by a crash. Call it only before the server serves, or under the
/// write lock.
pub fn remove_stale_partial(data_dir: &Path) {
    if let Err(err) = fs::remove_file(data_dir.join(PARTIAL))
        && err.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(error = %err.kind(), "a leftover file of a Discord bot's token could not be removed");
    }
}

/// The saved token, or `None` when there is none.
pub fn read(data_dir: &Path) -> Result<Option<Token>, TokenError> {
    let path = data_dir.join(FILE);
    let meta = match fs::metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(TokenError::Io),
    };
    if meta.len() > MAX_BYTES {
        return Err(TokenError::Damaged);
    }
    let bytes = fs::read(&path).map_err(|_| TokenError::Io)?;
    let stored: Stored = serde_json::from_slice(&bytes).map_err(|_| TokenError::Damaged)?;
    if stored.v != 1 {
        return Err(TokenError::Damaged);
    }
    Token::parse(&stored.token).map(Some).ok_or(TokenError::Damaged)
}

/// Saves the token, mode 0600 from the first byte.
pub fn write(data_dir: &Path, token: &Token) -> Result<(), TokenError> {
    remove_stale_partial(data_dir);
    let stored = Stored {
        v: 1,
        token: token.expose().to_owned(),
    };
    let bytes = serde_json::to_vec(&stored).map_err(|_| TokenError::Io)?;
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
        fs::rename(&partial, data_dir.join(FILE))
    })();
    if let Err(err) = result {
        tracing::error!(error = %err.kind(), "the Discord bot's token could not be saved");
        remove_stale_partial(data_dir);
        return Err(TokenError::Io);
    }
    Ok(())
}

/// Removes the saved token; none is fine.
pub fn remove(data_dir: &Path) -> Result<(), TokenError> {
    remove_stale_partial(data_dir);
    match fs::remove_file(data_dir.join(FILE)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => {
            tracing::error!(error = %err.kind(), "the Discord bot's token could not be removed");
            Err(TokenError::Io)
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn token(end: &str) -> Token {
        Token::parse(&format!("a-bot-for-tests.GaBcDe.not-a-real-token-{end}")).unwrap()
    }

    #[test]
    fn a_saved_token_reads_back_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), Ok(None));
        write(dir.path(), &token("aaaa")).unwrap();
        assert_eq!(read(dir.path()), Ok(Some(token("aaaa"))));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        write(dir.path(), &token("bbbb")).unwrap();
        assert_eq!(read(dir.path()), Ok(Some(token("bbbb"))));
        remove(dir.path()).unwrap();
        remove(dir.path()).unwrap();
        assert_eq!(read(dir.path()), Ok(None));
    }

    #[test]
    fn a_damaged_file_is_an_error_and_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        for text in [
            "not json",
            r#"{"v":2,"token":"a-bot-for-tests.GaBcDe.not-a-real-token-aaaa"}"#,
            r#"{"v":1,"token":"short"}"#,
            r#"{"v":1}"#,
        ] {
            fs::write(dir.path().join(FILE), text).unwrap();
            assert_eq!(read(dir.path()), Err(TokenError::Damaged), "{text}");
            assert_eq!(fs::read_to_string(dir.path().join(FILE)).unwrap(), text);
        }
    }

    #[test]
    fn a_leftover_partial_file_goes_at_startup_and_with_write_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        for action in 0..3 {
            fs::write(dir.path().join(PARTIAL), "leftover").unwrap();
            // A read leaves it: it could be a write's.
            let _ = read(dir.path());
            assert!(dir.path().join(PARTIAL).exists());
            match action {
                0 => remove_stale_partial(dir.path()),
                1 => write(dir.path(), &token("aaaa")).unwrap(),
                _ => remove(dir.path()).unwrap(),
            }
            assert!(!dir.path().join(PARTIAL).exists());
        }
    }
}
