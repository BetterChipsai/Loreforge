//! The disk space an update needs in `DATA_DIR`, and what the file system there allows (ADR-139).
//!
//! An install keeps, at its peak, all of these in `DATA_DIR` at once:
//! - the compressed download and the binary unpacked from it;
//! - a copy of the database for the preflight, the rollback snapshot, and half the database again
//!   for what a migration may add (2.5 × the database);
//! - the pre-update backup, about the size of the database, `assets/` and `maps/` together;
//! - [`HEADROOM`], so the wiki isn't left without room to write once it runs again.

use std::path::Path;

use loreforge_domain::admin::StorageView;

/// The space kept free beyond what an install itself writes.
pub const HEADROOM: u64 = 256 * 1024 * 1024;

/// The free space an install of a release needs: a download of `download` bytes holding a binary of
/// `binary` bytes, for an instance using `storage`.
pub fn required_free_bytes(download: u64, binary: u64, storage: &StorageView) -> u64 {
    let database = storage.database_bytes;
    let copies = database.saturating_mul(5) / 2;
    let backup = database
        .saturating_add(storage.assets_bytes)
        .saturating_add(storage.maps_bytes);
    download
        .saturating_add(binary)
        .saturating_add(copies)
        .saturating_add(backup)
        .saturating_add(HEADROOM)
}

/// What the file system of `DATA_DIR` says about itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Disk {
    /// The space this process may still write, when it can be told (unix).
    pub free_bytes: Option<u64>,
    /// It is mounted `noexec`, so an update's binary couldn't run from it (Linux).
    pub noexec: bool,
}

/// Asks the file system of `data_dir` (`statvfs`). Where that isn't possible, or fails, nothing is
/// known.
pub fn disk(data_dir: &Path) -> Disk {
    #[cfg(unix)]
    {
        match rustix::fs::statvfs(data_dir) {
            Ok(stat) => Disk {
                free_bytes: Some(stat.f_bavail.saturating_mul(stat.f_frsize)),
                noexec: noexec(stat.f_flag),
            },
            Err(err) => {
                tracing::debug!(error = %err, "could not ask the file system of DATA_DIR for its free space");
                Disk::default()
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        Disk::default()
    }
}

#[cfg(target_os = "linux")]
fn noexec(flags: rustix::fs::StatVfsMountFlags) -> bool {
    flags.contains(rustix::fs::StatVfsMountFlags::NOEXEC)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn noexec(_flags: rustix::fs::StatVfsMountFlags) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn an_install_needs_room_for_every_copy_at_once() {
        let storage = StorageView {
            database_bytes: 100 * MIB,
            assets_bytes: 300 * MIB,
            maps_bytes: 600 * MIB,
        };
        // 20 + 60 for the release, 250 for the database copies, 1000 for the backup, 256 spare.
        assert_eq!(
            required_free_bytes(20 * MIB, 60 * MIB, &storage),
            (20 + 60 + 250 + 1000 + 256) * MIB
        );
        let empty = StorageView {
            database_bytes: 0,
            assets_bytes: 0,
            maps_bytes: 0,
        };
        assert_eq!(required_free_bytes(0, 0, &empty), HEADROOM);
        let huge = StorageView {
            database_bytes: u64::MAX,
            assets_bytes: u64::MAX,
            maps_bytes: 1,
        };
        assert_eq!(required_free_bytes(1, 1, &huge), u64::MAX);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_system_says_how_much_is_free() {
        let dir = tempfile::tempdir().expect("a directory");
        assert!(disk(dir.path()).free_bytes.is_some_and(|free| free > 0));
        assert_eq!(disk(&dir.path().join("missing")), Disk::default());
    }
}
