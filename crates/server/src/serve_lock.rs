//! One server per data directory: a serving process holds an exclusive lock on
//! `DATA_DIR/.serve.lock`.
//!
//! - Every process takes the lock itself, with [`File::try_lock`]. No lock is handed across
//!   `exec`: adopting an inherited file descriptor needs `unsafe`, which the workspace forbids.
//! - For `serve`, `main` takes it before the database is opened and keeps it until the runtime
//!   has shut down, so nothing of a stopping server still runs once the next one may start. The
//!   file is opened close-on-exec, so an `exec` releases it as well; a program started that way
//!   takes the lock again itself.
//! - The short gaps around an `exec` fail closed: a process that finds the lock held refuses to
//!   start, so two processes never act on one data directory at once.
//! - A file system that can't lock files (`ENOLCK`, `EOPNOTSUPP`, unsupported) only gets a
//!   warning: refusing would keep such an install from starting at all.
//! - CLI commands (`backup`, `reindex`, `create-user`, …) never take it: they run beside a live
//!   server on purpose (ADR-012). `restore` is the exception: it fills an empty data directory,
//!   so no server may start on it meanwhile.
//! - The file stays empty and is never removed. The lock, not the file, is what counts, and the
//!   operating system drops it with the process, so a crash leaves nothing to clean up.
//! - A process opens the file once. On NFS, Linux emulates the lock with a POSIX lock, which a
//!   process loses when it closes any handle on the file, and the NFS server may keep a crashed
//!   client's lock until its lease runs out. `DATA_DIR` belongs on a local file system anyway:
//!   SQLite's WAL needs one too.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use loreforge_domain::brand::brand;

/// The lock file's name in `DATA_DIR`.
pub const LOCK_FILE: &str = ".serve.lock";

#[derive(Debug, thiserror::Error)]
pub enum ServeLockError {
    /// Another process holds the lock.
    #[error(
        "another {product} server is already using the data directory {} (DATA_DIR). Only one \
         server may use a data directory at a time: stop the other one, or give this one its own \
         DATA_DIR",
        data_dir.display(),
        product = brand().product_name
    )]
    Held { data_dir: PathBuf },
    #[error("could not create the data directory {}: {source}", path.display())]
    DataDir {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not lock {}: {source}", path.display())]
    Lock {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// The outcome of [`acquire`].
#[derive(Debug)]
#[must_use = "the data directory is locked only while the lock is kept"]
pub enum Acquired {
    /// This process holds the lock until the [`ServeLock`] is dropped.
    Locked(ServeLock),
    /// The file system can't lock files: nothing keeps a second server away.
    Unsupported(io::Error),
}

/// The held lock. Dropping it releases the lock.
#[derive(Debug)]
pub struct ServeLock {
    file: File,
}

impl Drop for ServeLock {
    fn drop(&mut self) {
        // Closing the file releases the lock as well, but Windows may do that only some time
        // after the close; unlocking first releases it at once everywhere.
        let _ = self.file.unlock();
    }
}

/// The lock file of `data_dir`.
pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(LOCK_FILE)
}

/// Takes the lock of `data_dir`, creating the directory and the lock file when they are missing.
/// Never waits: a lock another process holds is [`ServeLockError::Held`] at once.
pub fn acquire(data_dir: &Path) -> Result<Acquired, ServeLockError> {
    std::fs::create_dir_all(data_dir).map_err(|source| ServeLockError::DataDir {
        path: data_dir.to_owned(),
        source,
    })?;
    let path = path(data_dir);
    let failed = |source| ServeLockError::Lock {
        path: path.clone(),
        source,
    };
    let file = lock_file_options().open(&path).map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(Acquired::Locked(ServeLock { file })),
        Err(TryLockError::WouldBlock) => Err(ServeLockError::Held {
            data_dir: data_dir.to_owned(),
        }),
        Err(TryLockError::Error(err)) if locking_unsupported(&err) => Ok(Acquired::Unsupported(err)),
        Err(TryLockError::Error(err)) => Err(failed(err)),
    }
}

/// How lock files are opened: created when missing, never truncated, and on unix readable by the
/// owner only, so no other local user can open one to hold the lock.
pub(crate) fn lock_file_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// True for the errors of a file system (or platform) that can't lock files at all.
pub(crate) fn locking_unsupported(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::Unsupported {
        return true;
    }
    #[cfg(unix)]
    {
        use rustix::io::Errno;
        Errno::from_io_error(err)
            .is_some_and(|errno| [Errno::NOLCK, Errno::OPNOTSUPP, Errno::NOTSUP].contains(&errno))
    }
    #[cfg(windows)]
    {
        /// `ERROR_NOT_SUPPORTED`: the file system has no byte-range locks.
        const ERROR_NOT_SUPPORTED: i32 = 50;
        err.raw_os_error() == Some(ERROR_NOT_SUPPORTED)
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn lock(data_dir: &Path) -> ServeLock {
        match acquire(data_dir).unwrap() {
            Acquired::Locked(lock) => lock,
            Acquired::Unsupported(err) => panic!("the test directory can't lock files: {err}"),
        }
    }

    #[test]
    fn a_second_lock_on_the_same_directory_is_refused_until_the_first_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock(dir.path());

        let refused = acquire(dir.path()).unwrap_err();
        assert!(
            matches!(&refused, ServeLockError::Held { data_dir } if data_dir == dir.path()),
            "{refused:?}"
        );
        let message = refused.to_string();
        assert!(
            message.contains("already using the data directory")
                && message.contains(&dir.path().display().to_string())
                && message.contains("DATA_DIR"),
            "{message}"
        );

        drop(first);
        let again = lock(dir.path());
        drop(again);
    }

    #[test]
    fn directories_are_locked_separately() {
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let _one = lock(one.path());
        let _two = lock(two.path());
    }

    #[test]
    fn the_data_directory_and_the_lock_file_are_created_and_the_file_outlives_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("new").join("data");
        drop(lock(&data_dir));

        let file = std::fs::metadata(path(&data_dir)).unwrap();
        assert!(file.is_file() && file.len() == 0, "{file:?}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(file.permissions().mode() & 0o077, 0, "only the owner may open it");
        }
        // A lock file left behind, as after a crash, doesn't keep the next server out.
        drop(lock(&data_dir));
    }

    #[test]
    fn a_lock_file_that_cannot_be_opened_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(path(dir.path())).unwrap();
        let err = acquire(dir.path()).unwrap_err();
        assert!(matches!(err, ServeLockError::Lock { .. }), "{err:?}");
    }

    #[test]
    fn only_errors_of_file_systems_without_locks_count_as_unsupported() {
        assert!(locking_unsupported(&io::Error::from(io::ErrorKind::Unsupported)));
        assert!(!locking_unsupported(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
        #[cfg(unix)]
        {
            use rustix::io::Errno;
            for errno in [Errno::NOLCK, Errno::OPNOTSUPP, Errno::NOTSUP] {
                let err = io::Error::from_raw_os_error(errno.raw_os_error());
                assert!(locking_unsupported(&err), "{err}");
            }
            for errno in [Errno::BADF, Errno::INTR, Errno::IO] {
                let err = io::Error::from_raw_os_error(errno.raw_os_error());
                assert!(!locking_unsupported(&err), "{err}");
            }
        }
    }
}
