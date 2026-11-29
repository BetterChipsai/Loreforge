//! Backups (SPEC §2 `backup`, §12 M8; ADR-128): one tar archive holding a consistent snapshot of
//! the database and every file it names, and the restore that turns one back into a data
//! directory.
//!
//! The archive is a plain tar, so it can also be inspected or unpacked with standard tools:
//!
//! ```text
//! BACKUP.json                     what made it, and when
//! loreforge.db                    the database (VACUUM INTO: consistent, without the WAL)
//! assets/<id>/…                   every asset's files
//! maps/<image id>/…               every ready map or layer image (thumbnail, image or tiles)
//! maps/incoming/<image id>.upload uploads still waiting to be processed
//! ```

use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use loreforge_domain::brand::brand;
use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

use crate::clock::now_ms;
use crate::config::DATABASE_FILE;
use crate::db::{Db, DbError};

/// The manifest's name inside the archive.
pub const MANIFEST_FILE: &str = "BACKUP.json";
/// What the manifest's `format` says, so a restore can tell a backup from any other tar.
const FORMAT: &str = "backup";
/// Bumped when the archive layout changes in a way older restores can't read.
const FORMAT_VERSION: u32 = 1;
/// How often a backup starts over when a map image disappears while it is being copied.
const ATTEMPTS: usize = 3;
/// Prefixes of the scratch directories a backup or restore makes inside the data directory.
const BACKUP_SCRATCH: &str = ".backup-";
const RESTORE_SCRATCH: &str = ".restore-";

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("could not read or write files: {0}")]
    Io(#[from] std::io::Error),
    #[error("map images kept changing while the backup was made; try again")]
    Unstable,
    #[error("{0}")]
    Invalid(String),
}

/// `BACKUP.json`: what made the archive, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub format: String,
    pub format_version: u32,
    pub product: String,
    /// The server version that made the backup. A newer server migrates the database on start.
    pub version: String,
    /// Unix milliseconds.
    pub created_at: i64,
    pub assets: usize,
    pub map_images: usize,
}

/// The files a database snapshot names.
struct Inventory {
    assets: Vec<Uuid>,
    ready_images: Vec<Uuid>,
    waiting_images: Vec<Uuid>,
}

/// Writes a backup of the instance in `data_dir` into `out`, which it truncates first, and leaves
/// `out` positioned at its start. Safe while the server runs: the database is snapshotted with
/// `VACUUM INTO`, and if a map image the snapshot names is deleted before it was copied (a DM
/// replaced it meanwhile), the backup starts over.
pub async fn create(db: &Db, data_dir: &Path, out: File) -> Result<(File, Manifest), BackupError> {
    let mut out = out;
    let mut attempt = 1;
    loop {
        let (file, result) = create_once(db, data_dir, out).await?;
        out = file;
        match result {
            Err(BackupError::Unstable) if attempt < ATTEMPTS => {
                tracing::info!(attempt, "a map image changed during the backup; starting over");
                attempt += 1;
            }
            Err(err) => return Err(err),
            Ok(manifest) => return Ok((out, manifest)),
        }
    }
}

/// One attempt. Gives `out` back even when the attempt failed, so the caller can retry with it.
async fn create_once(
    db: &Db,
    data_dir: &Path,
    out: File,
) -> Result<(File, Result<Manifest, BackupError>), BackupError> {
    let scratch = tempfile::Builder::new()
        .prefix(BACKUP_SCRATCH)
        .tempdir_in(data_dir)?;
    let snapshot = scratch.path().join(DATABASE_FILE);
    snapshot_database(db, &snapshot).await?;
    let inventory = inventory(&snapshot).await?;

    let data_dir = data_dir.to_owned();
    let written = tokio::task::spawn_blocking(move || {
        let mut out = out;
        let result = write_archive(&data_dir, &snapshot, &inventory, &mut out);
        drop(scratch);
        (out, result)
    })
    .await
    .map_err(|err| BackupError::Io(std::io::Error::other(err)))?;
    Ok(written)
}

/// Copies the live database into `target` as one consistent snapshot. Runs on a read-only
/// connection, so writers carry on meanwhile.
async fn snapshot_database(db: &Db, target: &Path) -> Result<(), BackupError> {
    let target = target
        .to_str()
        .ok_or_else(|| BackupError::Invalid("the data directory's path isn't valid UTF-8".to_owned()))?;
    sqlx::query("VACUUM INTO ?")
        .bind(target)
        .execute(&db.reader)
        .await?;
    Ok(())
}

async fn inventory(snapshot: &Path) -> Result<Inventory, BackupError> {
    let mut conn = SqliteConnectOptions::new()
        .filename(snapshot)
        .read_only(true)
        .connect()
        .await?;
    let assets = sqlx::query_scalar!(r#"SELECT id AS "id: Uuid" FROM assets ORDER BY id"#)
        .fetch_all(&mut conn)
        .await?;
    let images = sqlx::query!(r#"SELECT id AS "id: Uuid", status FROM map_images ORDER BY id"#)
        .fetch_all(&mut conn)
        .await?;
    conn.close().await?;
    let mut inventory = Inventory {
        assets,
        ready_images: Vec::new(),
        waiting_images: Vec::new(),
    };
    for image in images {
        match image.status.as_str() {
            "ready" => inventory.ready_images.push(image.id),
            "processing" => inventory.waiting_images.push(image.id),
            // A failed image has nothing on disk worth keeping.
            _ => {}
        }
    }
    Ok(inventory)
}

fn write_archive(
    data_dir: &Path,
    snapshot: &Path,
    inventory: &Inventory,
    out: &mut File,
) -> Result<Manifest, BackupError> {
    out.set_len(0)?;
    out.seek(SeekFrom::Start(0))?;
    let manifest = Manifest {
        format: FORMAT.to_owned(),
        format_version: FORMAT_VERSION,
        product: brand().product_name.to_owned(),
        version: crate::version::current().to_owned(),
        created_at: now_ms(),
        assets: inventory.assets.len(),
        map_images: inventory.ready_images.len() + inventory.waiting_images.len(),
    };

    let mut tar = tar::Builder::new(&mut *out);
    tar.follow_symlinks(false);
    let json = serde_json::to_vec_pretty(&manifest).map_err(std::io::Error::other)?;
    let mut header = tar::Header::new_gnu();
    header.set_size(json.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(u64::try_from(manifest.created_at / 1000).unwrap_or(0));
    header.set_entry_type(tar::EntryType::Regular);
    tar.append_data(&mut header, MANIFEST_FILE, json.as_slice())?;
    tar.append_path_with_name(snapshot, DATABASE_FILE)?;

    let assets = data_dir.join("assets");
    for id in &inventory.assets {
        let name = id.as_hyphenated().to_string();
        let dir = assets.join(&name);
        if dir.is_dir() {
            tar.append_dir_all(format!("assets/{name}"), &dir)?;
        } else {
            // Assets are never deleted, so this is damage from outside; keep what is there.
            tracing::warn!(asset = %id, "an asset's files are missing; the backup goes on without them");
        }
    }

    let maps = data_dir.join("maps");
    for id in &inventory.ready_images {
        let name = id.as_hyphenated().to_string();
        let dir = maps.join(&name);
        if !dir.is_dir() {
            return Err(BackupError::Unstable);
        }
        tar.append_dir_all(format!("maps/{name}"), &dir)
            .map_err(vanished_means_unstable)?;
    }
    for id in &inventory.waiting_images {
        let name = format!("{}.upload", id.as_hyphenated());
        let path = maps.join("incoming").join(&name);
        if !path.is_file() {
            return Err(BackupError::Unstable);
        }
        tar.append_path_with_name(&path, format!("maps/incoming/{name}"))
            .map_err(vanished_means_unstable)?;
    }
    tar.finish()?;
    drop(tar);
    out.sync_all()?;
    out.seek(SeekFrom::Start(0))?;
    Ok(manifest)
}

/// A file deleted while it was copied: the snapshot is out of date, so the backup starts over.
fn vanished_means_unstable(err: std::io::Error) -> BackupError {
    if err.kind() == std::io::ErrorKind::NotFound {
        BackupError::Unstable
    } else {
        BackupError::Io(err)
    }
}

/// The archive's file name: `<product>-backup-<UTC date>-<time>.tar`.
pub fn file_name(manifest: &Manifest) -> String {
    let at = crate::clock::datetime(manifest.created_at);
    format!(
        "{}-backup-{:04}{:02}{:02}-{:02}{:02}{:02}.tar",
        brand().product_name.to_lowercase(),
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

/// Removes scratch directories a crashed backup or restore left in the data directory. Only
/// safe while neither runs (at startup).
pub async fn clear_scratch(data_dir: &Path) {
    let Ok(mut entries) = tokio::fs::read_dir(data_dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        if (name.starts_with(BACKUP_SCRATCH) || name.starts_with(RESTORE_SCRATCH))
            && let Err(err) = tokio::fs::remove_dir_all(entry.path()).await
        {
            tracing::warn!(path = %entry.path().display(), error = %err, "could not remove a leftover backup scratch directory");
        }
    }
}

/// Unpacks a backup into `data_dir`, which must not hold an instance yet. The archive is checked
/// entry by entry (only the expected paths, plain files and directories, nothing outside the data
/// directory), unpacked beside the target, migrated to this version's schema, and only then moved
/// into place. Every session in the backup is ended, so everyone signs in again, and its reset
/// and invite links no longer work.
pub async fn restore(archive: &Path, data_dir: &Path) -> Result<Manifest, BackupError> {
    ensure_empty(data_dir)?;
    std::fs::create_dir_all(data_dir)?;
    let scratch = tempfile::Builder::new()
        .prefix(RESTORE_SCRATCH)
        .tempdir_in(data_dir)?;

    let staging = scratch.path().to_owned();
    let archive = archive.to_owned();
    let manifest = tokio::task::spawn_blocking(move || unpack(&archive, &staging))
        .await
        .map_err(|err| BackupError::Io(std::io::Error::other(err)))??;

    let database = scratch.path().join(DATABASE_FILE);
    let db = Db::open(&database).await?;
    let prepared = prepare_restored(&db).await;
    db.close().await;
    prepared?;

    for name in [
        DATABASE_FILE.to_owned(),
        format!("{DATABASE_FILE}-wal"),
        format!("{DATABASE_FILE}-shm"),
        "assets".to_owned(),
        "maps".to_owned(),
    ] {
        let from = scratch.path().join(&name);
        if from.exists() {
            let to = data_dir.join(&name);
            // `ensure_empty` allowed only empty directories here.
            if to.is_dir() {
                std::fs::remove_dir(&to)?;
            }
            std::fs::rename(&from, &to)?;
        }
    }
    Ok(manifest)
}

/// Refuses to restore over an existing instance.
fn ensure_empty(data_dir: &Path) -> Result<(), BackupError> {
    let occupied = |path: PathBuf| -> bool {
        if path.is_dir() {
            std::fs::read_dir(&path).map_or(true, |mut entries| entries.next().is_some())
        } else {
            path.exists()
        }
    };
    if occupied(data_dir.join(DATABASE_FILE))
        || occupied(data_dir.join("assets"))
        || occupied(data_dir.join("maps"))
    {
        return Err(BackupError::Invalid(format!(
            "{} already holds an instance. Restore into an empty data directory (DATA_DIR), \
             or move the current one away first.",
            data_dir.display()
        )));
    }
    Ok(())
}

fn unpack(archive: &Path, staging: &Path) -> Result<Manifest, BackupError> {
    let invalid = |why: &str| {
        BackupError::Invalid(format!(
            "{} isn't a backup this version can restore: {why}",
            archive.display()
        ))
    };
    let file = File::open(archive)?;
    let mut tar = tar::Archive::new(file);
    tar.set_preserve_permissions(false);
    tar.set_unpack_xattrs(false);
    let mut seen_manifest = false;
    let mut seen_database = false;
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let kind = entry.header().entry_type();
        let components: Vec<_> = path.components().collect();
        if components.is_empty() || !components.iter().all(|c| matches!(c, Component::Normal(_))) {
            return Err(invalid("it names a file outside the data directory"));
        }
        let top = components[0].as_os_str().to_string_lossy().into_owned();
        let single_file = components.len() == 1 && kind == tar::EntryType::Regular;
        let allowed = match top.as_str() {
            MANIFEST_FILE => single_file,
            DATABASE_FILE => single_file,
            "assets" | "maps" => matches!(kind, tar::EntryType::Regular | tar::EntryType::Directory),
            _ => false,
        };
        if !allowed {
            return Err(invalid(&format!("unexpected entry {}", path.display())));
        }
        seen_manifest |= top == MANIFEST_FILE;
        seen_database |= top == DATABASE_FILE;
        if !entry.unpack_in(staging)? {
            return Err(invalid("it names a file outside the data directory"));
        }
    }
    if !seen_manifest || !seen_database {
        return Err(invalid("the manifest or the database is missing"));
    }
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(staging.join(MANIFEST_FILE))?)
        .map_err(|_| invalid("its manifest can't be read"))?;
    if manifest.format != FORMAT || manifest.format_version > FORMAT_VERSION {
        return Err(invalid("it was made in a newer or unknown format"));
    }
    std::fs::remove_file(staging.join(MANIFEST_FILE))?;
    Ok(manifest)
}

/// Checks the restored database and voids every bearer link it carried: sessions end, and
/// password-reset links and open invites stop working (an invite revoked after the backup was made
/// must not come back to life).
async fn prepare_restored(db: &Db) -> Result<(), BackupError> {
    let check: Vec<String> = sqlx::query_scalar("PRAGMA quick_check")
        .fetch_all(&db.reader)
        .await?;
    if check != ["ok"] {
        return Err(BackupError::Invalid(format!(
            "the backup's database is damaged: {}",
            check.join("; ")
        )));
    }
    let mut tx = db.write().await?;
    sqlx::query!("DELETE FROM sessions").execute(&mut *tx).await?;
    sqlx::query!("DELETE FROM password_resets")
        .execute(&mut *tx)
        .await?;
    let now = now_ms();
    sqlx::query!(
        "UPDATE invites SET revoked_at = ? WHERE used_at IS NULL AND revoked_at IS NULL",
        now
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}
