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
//!
//! Only those paths go in: anything else in the data directory (`backups/`, `updates/`, lock and
//! scratch files) never does, because the archive lists what the database snapshot names.

use std::ffi::OsStr;
use std::fs::{File, TryLockError};
use std::io::{Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use loreforge_domain::admin::StorageView;
use loreforge_domain::brand::brand;
use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

use crate::clock::now_ms;
use crate::config::DATABASE_FILE;
use crate::db::{Db, DbError};
use crate::serve_lock;

/// The manifest's name inside the archive.
pub const MANIFEST_FILE: &str = "BACKUP.json";
/// What the manifest's `format` says, so a restore can tell a backup from any other tar.
const FORMAT: &str = "backup";
/// Bumped when the archive layout changes in a way older restores can't read.
const FORMAT_VERSION: u32 = 1;
/// How often a backup starts over when a map image disappears while it is being copied.
const ATTEMPTS: usize = 3;
/// Prefixes of the scratch directories a backup or restore makes inside the data directory. A
/// backup file being written ([`write_new_file`]) has the same prefix, and [`PARTIAL_SUFFIX`].
const BACKUP_SCRATCH: &str = ".backup-";
const RESTORE_SCRATCH: &str = ".restore-";
const PARTIAL_SUFFIX: &str = ".partial";
/// `DATA_DIR/.backup.lock`. A backup holds a shared lock on it while its scratch directory or
/// partial file exists, and [`clear_scratch`] removes leftovers only while it holds the lock
/// alone, so a server start never deletes the files of a `loreforge backup` running beside it
/// (ADR-012). The file stays empty and is never removed.
pub const IN_USE_FILE: &str = ".backup.lock";
/// How long a backup waits for a server start to finish clearing leftovers.
const IN_USE_WAIT: Duration = Duration::from_secs(30);
/// Where backup files are saved inside the data directory, unless `loreforge backup --output`
/// says otherwise.
pub const BACKUPS_DIR: &str = "backups";
/// The middle of a pre-update backup's file name ([`pre_update_file_name`]).
const PRE_UPDATE: &str = "-pre-update-";
/// The length of the UTC time in a backup's file name, `YYYYMMDD-HHMMSS`.
const STAMP_LEN: usize = 15;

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
    /// The finished archive couldn't take its name, for example because a file has it already.
    #[error("could not save the backup as {}: {source}", .path.display())]
    Save {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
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

/// The disk space of what a backup holds: the database with its write-ahead log, `assets/` and
/// `maps/` (Admin → Settings, and the space an update needs). Saved backups, `updates/` and the
/// lock files aren't counted.
pub fn storage(data_dir: &Path) -> StorageView {
    let database = [
        DATABASE_FILE.to_owned(),
        format!("{DATABASE_FILE}-wal"),
        format!("{DATABASE_FILE}-shm"),
    ]
    .iter()
    .filter_map(|name| std::fs::metadata(data_dir.join(name)).ok())
    .map(|meta| meta.len())
    .sum();
    StorageView {
        database_bytes: database,
        assets_bytes: dir_size(&data_dir.join("assets")),
        maps_bytes: dir_size(&data_dir.join("maps")),
    }
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_size(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |meta| meta.len()),
            _ => 0,
        })
        .sum()
}

/// Writes a backup of the instance in `data_dir` into `out`, which it truncates first, and leaves
/// `out` positioned at its start. Safe while the server runs: the database is snapshotted with
/// `VACUUM INTO`, and if a map image the snapshot names is deleted before it was copied (a DM
/// replaced it meanwhile), the backup starts over.
pub async fn create(db: &Db, data_dir: &Path, out: File) -> Result<(File, Manifest), BackupError> {
    let in_use = InUse::hold(data_dir).await?;
    create_holding(db, data_dir, out, &in_use).await
}

/// [`create`], for a caller that holds [`IN_USE_FILE`] already.
async fn create_holding(
    db: &Db,
    data_dir: &Path,
    out: File,
    _in_use: &InUse,
) -> Result<(File, Manifest), BackupError> {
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

/// Writes a backup into a new file in `dir`, which it creates if needed, and returns the file's
/// path. `name` picks the file name once the backup is made, from its manifest (for example
/// [`file_name`] or [`pre_update_file_name`]), and must be a plain file name.
///
/// The archive is written into a hidden `.backup-*.partial` file in `dir` and only then takes its
/// name, so a file with that name is always a whole backup, and an existing file is never
/// replaced ([`BackupError::Save`]). The name is synced to disk before this returns. A crash
/// leaves the partial file behind; [`clear_scratch`] removes those in `DATA_DIR/backups` and
/// `DATA_DIR`.
pub async fn write_new_file<N: AsRef<OsStr>>(
    db: &Db,
    data_dir: &Path,
    dir: &Path,
    name: impl FnOnce(&Manifest) -> N,
) -> Result<PathBuf, BackupError> {
    // From before the partial file exists until it has its name.
    let in_use = InUse::hold(data_dir).await?;
    std::fs::create_dir_all(dir)?;
    let partial = tempfile::Builder::new()
        .prefix(BACKUP_SCRATCH)
        .suffix(PARTIAL_SUFFIX)
        .tempfile_in(dir)?;
    let (written, manifest) = create_holding(db, data_dir, partial.as_file().try_clone()?, &in_use).await?;
    drop(written);
    let name = name(&manifest);
    let name = name.as_ref();
    if !is_file_name(name) {
        // Dropping `partial` deletes it.
        return Err(BackupError::Invalid(format!(
            "{} isn't a file name",
            Path::new(name).display()
        )));
    }
    let target = dir.join(name);
    if let Err(err) = partial.persist_noclobber(&target) {
        return Err(BackupError::Save {
            path: target,
            source: err.error,
        });
    }
    // Until the directory is synced, a crash could undo the rename and leave the whole backup
    // under its partial name, which the next start removes.
    match sync_dir(dir) {
        Ok(()) => Ok(target),
        Err(source) => Err(BackupError::Save { path: target, source }),
    }
}

/// Makes the entries of `dir` durable. Unix only: Windows can't open a directory to sync it.
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        File::open(dir)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// One plain path component: no separator, no `.` or `..`, no drive or root.
fn is_file_name(name: &OsStr) -> bool {
    let mut parts = Path::new(name).components();
    matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(part)), None) if part == name
    )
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
    format!(
        "{}-backup-{}.tar",
        brand().product_name.to_lowercase(),
        utc_stamp(manifest.created_at)
    )
}

/// The file name of the backup made before an update from version `from` (`x.y.z`, the running
/// version): `<product>-pre-update-<from>-<UTC date>-<time>.tar`. Saved beside the other backups
/// in `DATA_DIR/backups`, where [`prune_pre_update`] keeps only the newest of them, one for each of
/// the last versions they were made from.
pub fn pre_update_file_name(manifest: &Manifest, from: &str) -> String {
    format!(
        "{}{PRE_UPDATE}{from}-{}.tar",
        brand().product_name.to_lowercase(),
        utc_stamp(manifest.created_at)
    )
}

/// `YYYYMMDD-HHMMSS`, in UTC.
fn utc_stamp(at_ms: i64) -> String {
    let at = crate::clock::datetime(at_ms);
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

/// The version and the `YYYYMMDD-HHMMSS` of a name [`pre_update_file_name`] made, or `None` for any
/// other name.
fn pre_update_parts(name: &str) -> Option<(&str, &str)> {
    let prefix = format!("{}{PRE_UPDATE}", brand().product_name.to_lowercase());
    let rest = name.strip_prefix(prefix.as_str())?.strip_suffix(".tar")?;
    let split = rest.len().checked_sub(STAMP_LEN + 1)?;
    if !rest.is_char_boundary(split) {
        return None;
    }
    let (from, stamp) = rest.split_at(split);
    let stamp = stamp.strip_prefix('-')?;
    let shaped = stamp.bytes().enumerate().all(|(at, byte)| {
        if at == 8 {
            byte == b'-'
        } else {
            byte.is_ascii_digit()
        }
    });
    (shaped && is_plain_version(from)).then_some((from, stamp))
}

/// `x.y.z`, three runs of digits.
fn is_plain_version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Deletes the pre-update backups in `dir` but the newest of each of the `keep` versions they were
/// last made from, newest by the time in their names, and returns the paths it deleted. Each
/// version counts once: an update tried again from the version that runs replaces the backup its
/// last try made, rather than costing the backup from before the update that brought that version
/// (a try that failed changed nothing in the database). Only regular files whose whole name has
/// the shape [`pre_update_file_name`] gives count: backups a DM made, partial files, links,
/// directories and anything else in `dir` are never touched. A missing `dir` holds none.
///
/// `written`, the backup just made in `dir`, is never deleted and counts as the newest of its
/// version, and that version as one of the `keep`, whatever the time in its name: with a clock
/// that is behind, it would otherwise look oldest.
pub fn prune_pre_update(dir: &Path, keep: usize, written: Option<&Path>) -> std::io::Result<Vec<PathBuf>> {
    let written = written.and_then(Path::file_name);
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    // Whether it is the one just written, its time, its whole name, and its version.
    let mut found: Vec<(bool, String, String, String)> = Vec::new();
    for entry in entries {
        let entry = entry?;
        // The entry's own type: a link is never followed.
        if !entry.file_type()?.is_file() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if let Some((from, stamp)) = pre_update_parts(&name) {
            let just_written = Some(OsStr::new(&name)) == written;
            found.push((just_written, stamp.to_owned(), from.to_owned(), name));
        }
    }
    // Newest first, the one just written before all: then by the time, then by the whole name, so
    // the order never depends on the directory listing.
    found.sort_unstable_by(|a, b| (b.0, &b.1, &b.3).cmp(&(a.0, &a.1, &a.3)));
    let mut versions: Vec<String> = Vec::new();
    let mut removed = Vec::new();
    for (just_written, _, from, name) in found {
        let newest_of_its_version = !versions.contains(&from);
        if newest_of_its_version {
            versions.push(from);
        }
        if just_written || (newest_of_its_version && versions.len() <= keep) {
            continue;
        }
        let path = dir.join(name);
        match std::fs::remove_file(&path) {
            Ok(()) => removed.push(path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(removed)
}

/// A backup's shared lock on [`IN_USE_FILE`], let go when dropped.
struct InUse(Option<File>);

impl InUse {
    /// Takes the lock, waiting while a server start clears leftovers (moments). A file system
    /// that can't lock files, or a lock file this process can't open, only loses the protection.
    async fn hold(data_dir: &Path) -> Result<Self, BackupError> {
        let file = match open_in_use(data_dir) {
            Ok(file) => file,
            Err(err) => {
                tracing::warn!(error = %err, "could not open the backup lock; a server starting meanwhile may remove this backup's files");
                return Ok(Self(None));
            }
        };
        let deadline = Instant::now() + IN_USE_WAIT;
        loop {
            match file.try_lock_shared() {
                Ok(()) => return Ok(Self(Some(file))),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(BackupError::Invalid(
                        "a starting server is still clearing files earlier backups left behind; \
                         try again"
                            .to_owned(),
                    ));
                }
                Err(TryLockError::Error(err)) if serve_lock::locking_unsupported(&err) => {
                    return Ok(Self(None));
                }
                Err(TryLockError::Error(err)) => return Err(err.into()),
            }
        }
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        if let Some(file) = &self.0 {
            let _ = file.unlock();
        }
    }
}

/// Opens [`IN_USE_FILE`], creating it when missing, readable by its owner only like the other lock
/// files, so no other local user can hold it ([`serve_lock::lock_file_options`]). Reading is
/// enough to lock it, so a file another user made readable (a `loreforge backup` run as root
/// before this was so) still works.
fn open_in_use(data_dir: &Path) -> std::io::Result<File> {
    let path = data_dir.join(IN_USE_FILE);
    let opened = serve_lock::lock_file_options().open(&path);
    match opened {
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => File::open(&path),
        opened => opened,
    }
}

/// Removes what crashed backups and restores left behind: scratch directories and partial backup
/// files in the data directory, and partial backup files in `DATA_DIR/backups`. Run at server
/// start, under the serve lock, so no restore runs (`loreforge restore` holds that lock too).
/// While a backup runs beside the server ([`IN_USE_FILE`]), everything stays until the next
/// start: its files can't be told from older ones.
pub async fn clear_scratch(data_dir: &Path) {
    let lock = match open_in_use(data_dir) {
        Ok(file) => file,
        // No data directory: nothing to clear.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => {
            tracing::warn!(error = %err, "could not check for a running backup; files earlier backups left behind stay");
            return;
        }
    };
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            tracing::info!(
                "a backup is running, so files earlier backups left behind stay until the next start"
            );
            return;
        }
        // Without locks a running backup can't be seen, as before the lock existed.
        Err(TryLockError::Error(err)) if serve_lock::locking_unsupported(&err) => {}
        Err(TryLockError::Error(err)) => {
            tracing::warn!(error = %err, "could not check for a running backup; files earlier backups left behind stay");
            return;
        }
    }
    clear_leftovers(data_dir).await;
    let _ = lock.unlock();
}

async fn clear_leftovers(data_dir: &Path) {
    if let Ok(mut entries) = tokio::fs::read_dir(data_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with(BACKUP_SCRATCH) || name.starts_with(RESTORE_SCRATCH)) {
                continue;
            }
            // The entry's own type: a link is never followed.
            let removed = match entry.file_type().await {
                Ok(kind) if kind.is_dir() => tokio::fs::remove_dir_all(entry.path()).await,
                // A partial file of `loreforge backup --output` into the data directory.
                Ok(kind) if kind.is_file() && name.ends_with(PARTIAL_SUFFIX) => {
                    tokio::fs::remove_file(entry.path()).await
                }
                _ => continue,
            };
            if let Err(err) = removed {
                tracing::warn!(path = %entry.path().display(), error = %err, "could not remove a leftover backup scratch file");
            }
        }
    }
    let Ok(mut entries) = tokio::fs::read_dir(data_dir.join(BACKUPS_DIR)).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_file = entry.file_type().await.is_ok_and(|kind| kind.is_file());
        if is_file
            && name.starts_with(BACKUP_SCRATCH)
            && name.ends_with(PARTIAL_SUFFIX)
            && let Err(err) = tokio::fs::remove_file(entry.path()).await
        {
            tracing::warn!(path = %entry.path().display(), error = %err, "could not remove a leftover partial backup file");
        }
    }
}

/// Unpacks a backup into `data_dir`, which must not hold an instance yet. The archive is checked
/// entry by entry (only the expected paths, plain files and directories, nothing outside the data
/// directory), unpacked beside the target, migrated to this version's schema, and only then moved
/// into place. Every session in the backup is ended, so everyone signs in again, and its reset
/// and invite links and OAuth grants no longer work.
///
/// The caller holds the serve lock of `data_dir` ([`serve_lock`]), so no server starts on it
/// meanwhile: that start would remove the scratch directory ([`clear_scratch`]).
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
    ensure_not_newer(&manifest)?;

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

/// Refuses a backup a newer version made: its data may be in a form this version doesn't know,
/// also when no migration says so (the database itself records the newest version that opened
/// it, which refuses it too: [`crate::db::DbError::OpenedByNewer`]).
fn ensure_not_newer(manifest: &Manifest) -> Result<(), BackupError> {
    let made_by = semver::Version::parse(&manifest.version);
    let current = semver::Version::parse(crate::version::current());
    if let (Ok(made_by), Ok(current)) = (made_by, current)
        && made_by.cmp_precedence(&current).is_gt()
    {
        return Err(BackupError::Invalid(format!(
            "the backup was made by version {made_by}, which is newer than this version \
             ({current}): restore it with version {made_by} or newer"
        )));
    }
    Ok(())
}

/// Refuses to restore over an existing instance: its database, `assets/` or `maps/`, or an
/// `updates/` that may name an installed update, which the launcher would start on the restored
/// data instead of the version the operator chose.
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
        || occupied(data_dir.join(crate::update::layout::UPDATES_DIR))
    {
        return Err(BackupError::Invalid(format!(
            "{} already holds an instance (its database, assets/, maps/ or updates/). Restore \
             into an empty data directory (DATA_DIR), or move the current one away first.",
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

/// Checks the restored database and voids the bearer links it carried: sessions end, password-reset
/// links and open invites stop working (an invite revoked after the backup was made must not come
/// back to life), and OAuth grants (with their refresh tokens), pending authorization codes end:
/// a grant revoked after the backup was made must not come back for 90 days. The `lf_` tokens
/// people made in Account end too (a revoked token is a deleted row, so an older backup would
/// bring it back with its write and publish scopes); people make new ones. Registered clients
/// stay (they hold no capability).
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
    sqlx::query!("DELETE FROM oauth_codes").execute(&mut *tx).await?;
    // Every token and OAuth grant; the refresh tokens cascade from their grant.
    sqlx::query!("DELETE FROM api_tokens").execute(&mut *tx).await?;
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// 2026-11-29 12:34:56 UTC.
    const AT: i64 = 1_795_955_696_000;

    fn manifest(created_at: i64) -> Manifest {
        Manifest {
            format: FORMAT.to_owned(),
            format_version: FORMAT_VERSION,
            product: brand().product_name.to_owned(),
            version: "0.1.0".to_owned(),
            created_at,
            assets: 0,
            map_images: 0,
        }
    }

    /// A file name in the product's style: `product("-backup-…")` is `loreforge-backup-…`.
    fn product(rest: &str) -> String {
        format!("{}{rest}", brand().product_name.to_lowercase())
    }

    /// The time in a pre-update backup's name.
    fn stamp_of(name: &str) -> Option<&str> {
        pre_update_parts(name).map(|(_, stamp)| stamp)
    }

    #[test]
    fn pre_update_backups_are_named_like_the_others_and_recognised_by_their_name() {
        let made = manifest(AT);
        assert_eq!(file_name(&made), product("-backup-20261129-123456.tar"));
        let name = pre_update_file_name(&made, "0.2.0");
        assert_eq!(name, product("-pre-update-0.2.0-20261129-123456.tar"));
        assert_eq!(stamp_of(&name), Some("20261129-123456"));
        assert_eq!(
            stamp_of(&pre_update_file_name(&made, "10.20.30")),
            Some("20261129-123456")
        );
        // The running version always makes a name that pruning recognises.
        assert!(stamp_of(&pre_update_file_name(&made, crate::version::current())).is_some());
        assert_eq!(stamp_of(&file_name(&made)), None, "a DM's backup");
        for other in [
            product("-pre-update-0.2.0-20261129-123456.tar.partial"),
            product("-pre-update-0.2.0-20261129-123456.TAR"),
            product("-pre-update-0.2.0-20261129-123456"),
            product("-pre-update-0.2.0-20261129-12345.tar"),
            product("-pre-update-0.2.0-2026112-123456.tar"),
            product("-pre-update-0.2.0-20261129_123456.tar"),
            product("-pre-update-0.2.0-2026112a-123456.tar"),
            product("-pre-update-0.2.0--20261129-123456.tar"),
            product("-pre-update-0.2.0-x-20261129-123456.tar"),
            product("-pre-update-v0.2.0-20261129-123456.tar"),
            product("-pre-update-0.2-20261129-123456.tar"),
            product("-pre-update-0.2.0.1-20261129-123456.tar"),
            product("-pre-update-0.2.0-rc.1-20261129-123456.tar"),
            product("-pre-update--20261129-123456.tar"),
            product("-pre-update-20261129-123456.tar"),
            product("-pre-update-é-20261129-123456.tar"),
            product("-pre-update-0.2.0-20261129-123456.tar "),
            // The time would start inside a character.
            product("-pre-update-0.2.0é123456789012345.tar"),
            format!(" {}", product("-pre-update-0.2.0-20261129-123456.tar")),
            "other-pre-update-0.2.0-20261129-123456.tar".to_owned(),
            format!("my-{}", product("-pre-update-0.2.0-20261129-123456.tar")),
            ".backup-abc123.partial".to_owned(),
            String::new(),
        ] {
            assert_eq!(stamp_of(&other), None, "{other:?}");
        }
    }

    #[test]
    fn pruning_keeps_the_newest_pre_update_backups_and_touches_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        // Oldest to newest. By name, 0.10.0 sorts before 0.9.0; the time in the name decides.
        let pre_update = [
            product("-pre-update-0.1.0-20260101-000000.tar"),
            product("-pre-update-0.2.0-20260201-000000.tar"),
            product("-pre-update-0.9.0-20260301-000000.tar"),
            product("-pre-update-0.10.0-20260301-000001.tar"),
        ];
        let others = [
            product("-backup-20250101-000000.tar"),
            product("-backup-20270101-000000.tar"),
            product("-pre-update-0.1.0-20200101-000000.tar.partial"),
            product("-pre-update-v0.1.0-20200101-000000.tar"),
            "other-pre-update-0.1.0-20200101-000000.tar".to_owned(),
            ".backup-abc123.partial".to_owned(),
            "notes.txt".to_owned(),
        ];
        for name in pre_update.iter().chain(&others) {
            std::fs::write(dir.path().join(name), name).unwrap();
        }
        // A directory with a pre-update name is not a backup.
        let folder = product("-pre-update-0.1.0-20100101-000000.tar");
        std::fs::create_dir(dir.path().join(&folder)).unwrap();

        let removed = prune_pre_update(dir.path(), 2, None).unwrap();
        assert_eq!(
            removed,
            vec![dir.path().join(&pre_update[1]), dir.path().join(&pre_update[0])]
        );
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        let mut expected: Vec<String> = pre_update[2..]
            .iter()
            .chain(&others)
            .cloned()
            .chain([folder.clone()])
            .collect();
        expected.sort();
        assert_eq!(left, expected);

        assert_eq!(
            prune_pre_update(dir.path(), 2, None).unwrap(),
            Vec::<PathBuf>::new()
        );
        assert_eq!(
            prune_pre_update(dir.path(), 5, None).unwrap(),
            Vec::<PathBuf>::new()
        );
        assert_eq!(prune_pre_update(dir.path(), 0, None).unwrap().len(), 2);
        for name in others.iter().chain([&folder]) {
            assert!(dir.path().join(name).exists(), "{name} is kept");
        }
        assert_eq!(
            prune_pre_update(&dir.path().join("missing"), 2, None).unwrap(),
            Vec::<PathBuf>::new()
        );
    }

    #[test]
    fn pruning_keeps_the_backup_just_written_whatever_the_time_in_its_name() {
        let dir = tempfile::tempdir().unwrap();
        // The clock was ahead when these were made, or is behind now.
        let earlier = [
            product("-pre-update-0.1.0-20300101-000000.tar"),
            product("-pre-update-0.2.0-20300201-000000.tar"),
            product("-pre-update-0.3.0-20300301-000000.tar"),
        ];
        let written = dir.path().join(product("-pre-update-0.4.0-20260101-000000.tar"));
        for path in earlier
            .iter()
            .map(|name| dir.path().join(name))
            .chain([written.clone()])
        {
            std::fs::write(path, b"whole").unwrap();
        }

        let removed = prune_pre_update(dir.path(), 2, Some(&written)).unwrap();
        assert_eq!(
            removed,
            vec![dir.path().join(&earlier[1]), dir.path().join(&earlier[0])]
        );
        assert!(written.exists() && dir.path().join(&earlier[2]).exists());
        // It counts as one kept even with nothing else to keep, and survives keep 0.
        assert_eq!(
            prune_pre_update(dir.path(), 1, Some(&written)).unwrap(),
            vec![dir.path().join(&earlier[2])]
        );
        assert_eq!(
            prune_pre_update(dir.path(), 0, Some(&written)).unwrap(),
            Vec::<PathBuf>::new()
        );
        assert!(written.exists());
        // A name that isn't there protects nothing.
        let elsewhere = dir.path().join(product("-pre-update-0.9.0-20260101-000000.tar"));
        assert_eq!(
            prune_pre_update(dir.path(), 0, Some(&elsewhere)).unwrap(),
            vec![written.clone()]
        );
    }

    /// Installs tried again from the version that runs, after failing past their backup: each
    /// replaces the backup of the last try, and the backup from before the update that brought
    /// that version stays, so going back a version by backup is still possible.
    #[test]
    fn pruning_counts_each_version_backed_up_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(product(name));
        let older = [
            "-pre-update-0.2.0-20260101-000000.tar",
            "-pre-update-0.3.0-20260201-000000.tar",
        ];
        for name in older {
            std::fs::write(path(name), b"whole").unwrap();
        }
        // The first try from 0.4.0, as an update that gets through would, keeps 0.3.0's.
        let first = path("-pre-update-0.4.0-20260301-000000.tar");
        std::fs::write(&first, b"whole").unwrap();
        assert_eq!(
            prune_pre_update(dir.path(), 2, Some(&first)).unwrap(),
            vec![path(older[0])]
        );
        // The tries after it replace each other.
        let mut last = first;
        for stamp in ["20260302-000000", "20260303-000000"] {
            let next = path(&format!("-pre-update-0.4.0-{stamp}.tar"));
            std::fs::write(&next, b"whole").unwrap();
            assert_eq!(
                prune_pre_update(dir.path(), 2, Some(&next)).unwrap(),
                vec![last.clone()]
            );
            last = next;
        }
        let mut left: Vec<PathBuf> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        left.sort();
        assert_eq!(left, [path(older[1]), last.clone()]);
        // Also when the clock went back meanwhile: the one just written is the version's newest.
        let behind = path("-pre-update-0.4.0-20250101-000000.tar");
        std::fs::write(&behind, b"whole").unwrap();
        assert_eq!(
            prune_pre_update(dir.path(), 2, Some(&behind)).unwrap(),
            vec![last]
        );
        // Without one just written, the newest of each version counts.
        std::fs::write(path("-pre-update-0.3.0-20260215-000000.tar"), b"whole").unwrap();
        assert_eq!(
            prune_pre_update(dir.path(), 2, None).unwrap(),
            vec![path(older[1])]
        );
    }

    #[cfg(unix)]
    #[test]
    fn pruning_never_deletes_a_link_or_what_it_points_to() {
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join(product("-backup-20250101-000000.tar"));
        std::fs::write(&mine, b"a DM's backup").unwrap();
        let link = dir.path().join(product("-pre-update-0.1.0-20200101-000000.tar"));
        std::os::unix::fs::symlink(&mine, &link).unwrap();
        assert_eq!(
            prune_pre_update(dir.path(), 0, None).unwrap(),
            Vec::<PathBuf>::new()
        );
        assert!(std::fs::symlink_metadata(&link).is_ok());
        assert_eq!(std::fs::read(&mine).unwrap(), b"a DM's backup");
    }

    #[test]
    fn a_backup_file_name_is_one_plain_path_component() {
        for good in [
            "backup.tar",
            "loreforge-backup-20261129-123456.tar",
            ".hidden",
            "a b.tar",
        ] {
            assert!(is_file_name(OsStr::new(good)), "{good:?}");
        }
        for bad in [
            "", ".", "..", "a/b.tar", "../b.tar", "/b.tar", "b.tar/", "./b.tar",
        ] {
            assert!(!is_file_name(OsStr::new(bad)), "{bad:?}");
        }
        #[cfg(windows)]
        for bad in [r"a\b.tar", "C:b.tar", r"\\server\share"] {
            assert!(!is_file_name(OsStr::new(bad)), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn leftover_partial_backups_are_cleared_at_startup_and_finished_ones_kept() {
        let data_dir = tempfile::tempdir().unwrap();
        let backups = data_dir.path().join(BACKUPS_DIR);
        std::fs::create_dir(&backups).unwrap();
        let partial = backups.join(".backup-a1B2c3.partial");
        let finished = [
            product("-backup-20250101-000000.tar"),
            product("-pre-update-0.1.0-20250101-000000.tar"),
            ".backup-notes.txt".to_owned(),
            "draft.partial".to_owned(),
        ];
        std::fs::write(&partial, b"cut off").unwrap();
        for name in &finished {
            std::fs::write(backups.join(name), b"whole").unwrap();
        }
        // A directory that only looks like a partial file is someone else's.
        let folder = backups.join(".backup-folder.partial");
        std::fs::create_dir(&folder).unwrap();
        let scratch = data_dir.path().join(".backup-x1y2z3");
        std::fs::create_dir(&scratch).unwrap();
        std::fs::write(scratch.join(DATABASE_FILE), b"snapshot").unwrap();
        let restoring = data_dir.path().join(".restore-q1w2e3");
        std::fs::create_dir(&restoring).unwrap();
        // `loreforge backup --output` into the data directory writes its partial file there.
        let top_partial = data_dir.path().join(".backup-r4t5y6.partial");
        std::fs::write(&top_partial, b"cut off").unwrap();
        let top_other = data_dir.path().join(".backup-notes.txt");
        std::fs::write(&top_other, b"someone's").unwrap();
        let updates = data_dir.path().join("updates");
        std::fs::create_dir(&updates).unwrap();

        clear_scratch(data_dir.path()).await;
        assert!(!partial.exists());
        assert!(!scratch.exists());
        assert!(!restoring.exists());
        assert!(!top_partial.exists());
        assert!(top_other.exists());
        for name in &finished {
            assert!(backups.join(name).exists(), "{name} is kept");
        }
        assert!(folder.is_dir());
        assert!(updates.is_dir());
        // Nothing to clear is fine too.
        clear_scratch(&data_dir.path().join("missing")).await;
    }

    #[tokio::test]
    async fn a_running_backup_keeps_every_leftover_until_the_next_start() {
        let data_dir = tempfile::tempdir().unwrap();
        let backups = data_dir.path().join(BACKUPS_DIR);
        std::fs::create_dir(&backups).unwrap();
        let partial = backups.join(".backup-a1B2c3.partial");
        std::fs::write(&partial, b"being written").unwrap();
        let scratch = data_dir.path().join(".backup-x1y2z3");
        std::fs::create_dir(&scratch).unwrap();

        // A `loreforge backup` beside the server holds the lock while it writes these.
        let running = InUse::hold(data_dir.path()).await.unwrap();
        assert!(running.0.is_some(), "the test directory can lock files");
        clear_scratch(data_dir.path()).await;
        assert!(partial.exists() && scratch.exists());

        drop(running);
        clear_scratch(data_dir.path()).await;
        assert!(!partial.exists() && !scratch.exists());
    }

    #[tokio::test]
    async fn a_backup_waits_while_a_starting_server_clears_leftovers() {
        let data_dir = tempfile::tempdir().unwrap();
        let clearing = open_in_use(data_dir.path()).unwrap();
        clearing.try_lock().unwrap();

        let dir = data_dir.path().to_owned();
        let backup = tokio::spawn(async move { InUse::hold(&dir).await.map(|held| held.0.is_some()) });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!backup.is_finished(), "the backup waits");

        clearing.unlock().unwrap();
        let held = tokio::time::timeout(Duration::from_secs(5), backup)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(held);
    }

    /// Like `.serve.lock` and `.cli.lock`: no other local user can open it to hold it.
    #[cfg(unix)]
    #[test]
    fn the_backup_lock_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let data_dir = tempfile::tempdir().unwrap();
        drop(open_in_use(data_dir.path()).unwrap());
        let mode = std::fs::metadata(data_dir.path().join(IN_USE_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
