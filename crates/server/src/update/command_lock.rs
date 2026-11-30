//! `DATA_DIR/.cli.lock`: who besides the server has the database open (ADR-141).
//!
//! A rollback renames the snapshot over `loreforge.db`, so it must know that nothing else writes to
//! the database since the snapshot was taken. The server is covered (the install takes the snapshot
//! on its single writer connection, and a trial confirms before it serves), but commands run beside
//! it in processes of their own (ADR-012), and the launcher checks them only when they start (R1).
//! So:
//! - every command that opens `loreforge.db` holds this lock **shared** from right before it opens
//!   the database until it has closed it ([`hold_shared`]), and once it holds it refuses to go on
//!   while an update is on trial or being rolled back
//!   ([`super::trial::ensure_no_trial`]): a command at its password prompt during an install
//!   reaches the database only after the trial is settled;
//! - whatever replaces the database underneath them holds it **exclusively**: the install from its
//!   snapshot until its exec (which releases it: the file is close-on-exec), so a command still
//!   running keeps the install from committing, and the launcher while it restores a snapshot
//!   ([`try_exclusive`]), which waits for the next start while a command holds it.
//!
//! The file stays empty and is never removed. Like `.serve.lock`, it is readable by its owner only,
//! so no other local user can open it to hold the lock (shared, a rollback would wait for ever;
//! exclusively, every command would give up). `serve` creates it when it starts ([`create`]), so it
//! belongs to the server's user before any command runs; a command run as root can still open it.
//! It is opened read-only when this user can't write it, since a read-only file locks just as
//! well, and a command that can't open it at all (another user made it) refuses, naming it. A file
//! system that can't lock files only loses this protection, as with `.serve.lock`.

use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::serve_lock::{lock_file_options, locking_unsupported};

/// The lock file's name in `DATA_DIR`.
pub const LOCK_FILE: &str = ".cli.lock";
/// How long a command waits while an install or a rollback holds the lock.
pub const WAIT: Duration = Duration::from_secs(30);

/// A command's shared hold. Dropping it lets go.
#[derive(Debug)]
#[must_use = "the database counts as in use only while the lock is kept"]
pub struct Shared(Option<File>);

impl Drop for Shared {
    fn drop(&mut self) {
        if let Some(file) = &self.0 {
            let _ = file.unlock();
        }
    }
}

/// An exclusive hold: no command has the database open. Dropping it lets go.
#[derive(Debug)]
#[must_use = "commands are kept away only while the lock is kept"]
pub struct Exclusive(Option<File>);

impl Drop for Exclusive {
    fn drop(&mut self) {
        if let Some(file) = &self.0 {
            let _ = file.unlock();
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CommandLockError {
    /// An install or a rollback held it for longer than [`WAIT`], or (for [`try_exclusive`]) a
    /// command holds it.
    #[error("the database is in use")]
    Held,
    #[error("could not lock {}: {source}", path.display())]
    Lock {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// The lock file of `data_dir`.
pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(LOCK_FILE)
}

/// Takes the lock shared, for a command about to open the database, waiting up to [`WAIT`] while
/// it is held exclusively. Creates the data directory when it is missing, as opening the database
/// would.
pub async fn hold_shared(data_dir: &Path) -> Result<Shared, CommandLockError> {
    hold_shared_within(data_dir, WAIT).await
}

async fn hold_shared_within(data_dir: &Path, wait: Duration) -> Result<Shared, CommandLockError> {
    let Some(file) = open(data_dir)? else {
        return Ok(Shared(None));
    };
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock_shared() {
            Ok(()) => return Ok(Shared(Some(file))),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(TryLockError::WouldBlock) => return Err(CommandLockError::Held),
            Err(TryLockError::Error(err)) if locking_unsupported(&err) => return Ok(Shared(None)),
            Err(TryLockError::Error(source)) => {
                return Err(CommandLockError::Lock {
                    path: path(data_dir),
                    source,
                });
            }
        }
    }
}

/// Takes the lock exclusively without waiting: [`CommandLockError::Held`] while a command has the
/// database open.
pub fn try_exclusive(data_dir: &Path) -> Result<Exclusive, CommandLockError> {
    let Some(file) = open(data_dir)? else {
        return Ok(Exclusive(None));
    };
    match file.try_lock() {
        Ok(()) => Ok(Exclusive(Some(file))),
        Err(TryLockError::WouldBlock) => Err(CommandLockError::Held),
        Err(TryLockError::Error(err)) if locking_unsupported(&err) => Ok(Exclusive(None)),
        Err(TryLockError::Error(source)) => Err(CommandLockError::Lock {
            path: path(data_dir),
            source,
        }),
    }
}

/// Creates the lock file unless it is there, for `serve` at its start: the file then belongs to the
/// server's user.
pub fn create(data_dir: &Path) -> Result<(), CommandLockError> {
    open(data_dir).map(drop)
}

/// Opens the lock file, creating it (and the data directory) when missing, readable by its owner
/// only. `None` on a platform whose file system can't be locked at all.
fn open(data_dir: &Path) -> Result<Option<File>, CommandLockError> {
    let failed = |source| CommandLockError::Lock {
        path: path(data_dir),
        source,
    };
    std::fs::create_dir_all(data_dir).map_err(failed)?;
    let path = path(data_dir);
    let opened = lock_file_options().open(&path);
    let file = match opened {
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => File::open(&path),
        opened => opened,
    };
    match file {
        Ok(file) => Ok(Some(file)),
        Err(err) if locking_unsupported(&err) => Ok(None),
        Err(err) => Err(failed(err)),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[tokio::test]
    async fn commands_share_the_lock_and_keep_a_rollback_away() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let first = hold_shared(&data).await.unwrap();
        let second = hold_shared(&data).await.unwrap();
        assert!(path(&data).is_file(), "made with the data directory");
        assert!(matches!(try_exclusive(&data), Err(CommandLockError::Held)));
        drop(first);
        assert!(matches!(try_exclusive(&data), Err(CommandLockError::Held)));
        drop(second);
        let exclusive = try_exclusive(&data).unwrap();
        assert!(matches!(try_exclusive(&data), Err(CommandLockError::Held)));
        drop(exclusive);
        drop(try_exclusive(&data).unwrap());
    }

    /// No other local user can open the file to hold the lock.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_file_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let mode = |data: &Path| std::fs::metadata(path(data)).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("by-a-command");
        drop(hold_shared(&data).await.unwrap());
        assert_eq!(mode(&data), 0o600);
        let data = dir.path().join("by-the-server");
        create(&data).unwrap();
        assert_eq!(mode(&data), 0o600);
        drop(try_exclusive(&data).unwrap());
        assert_eq!(mode(&data), 0o600, "an existing file is opened as it is");
    }

    #[tokio::test]
    async fn a_command_waits_for_an_install_then_gives_up() {
        let dir = tempfile::tempdir().unwrap();
        let exclusive = try_exclusive(dir.path()).unwrap();
        let wait = Duration::from_millis(300);
        let started = Instant::now();
        assert!(matches!(
            hold_shared_within(dir.path(), wait).await,
            Err(CommandLockError::Held)
        ));
        assert!(started.elapsed() >= wait);

        // Let go meanwhile, the command goes on.
        let data = dir.path().to_owned();
        let waiting =
            tokio::spawn(async move { hold_shared_within(&data, Duration::from_secs(60)).await.map(drop) });
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(exclusive);
        waiting.await.unwrap().unwrap();
    }
}
