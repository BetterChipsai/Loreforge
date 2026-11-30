//! The preflight: before an update is started, its binary migrates a copy of the database and reads
//! everything in it, so a release that can't open or read the campaign is never started (ADR-141).
//!
//! `loreforge preflight --database <path>` is part of the contract every release keeps: the
//! version running the install starts it from the new release's directory, on a scratch copy of the
//! database, and reads the one JSON line it prints to stdout:
//!
//! ```json
//! {"ok":true,"version":"0.4.0","migrations":2,"unreadable":0,"elapsedMs":840}
//! ```
//!
//! - `ok`: the database opened and migrated, `PRAGMA integrity_check` and `foreign_key_check` found
//!   nothing, and the scan ran. The command exits 0 exactly when it is `true`.
//! - `version`: the version the binary reports, which must be the release's.
//! - `migrations`: how many migrations it applied to the copy.
//! - `unreadable`: how many pages, maps and universes it couldn't read or project ([`scan`]). The
//!   version running the install scans the live database the same way, and the new one may not find
//!   more.
//! - `elapsedMs`: how long opening and migrating the copy took, which the new version's start will
//!   take again on the real database.
//! - On failure `ok` is `false`, the fields not reached are `null`, and `error` says why.
//!
//! The command never touches `DATA_DIR`, and the launcher never redirects it to another version.

use std::path::Path;
use std::time::Instant;

use loreforge_domain::accounts::Role;
use loreforge_domain::pages::project_content;
use loreforge_domain::viewer::Viewer;
use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, Connection};
use uuid::Uuid;

use crate::db::{Db, DbError};
use crate::http::ApiError;
use crate::maps::MapJobs;
use crate::repo::audience::ViewerKey;
use crate::repo::{maps, pages, universes, users};
use crate::services::derive::ContentInputs;
use crate::services::maps::map_view;

/// What [`scan`] read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Scan {
    /// Pages read, trashed ones included.
    pub pages: u64,
    pub maps: u64,
    /// Pages, maps and universes that couldn't be read or projected.
    pub unreadable: u64,
}

/// Reads and projects every page and map as the first active DM would see them (any DM, if there
/// is none), and counts what fails: a universe whose row doesn't read back; a page whose stored
/// content, or what its content depends on, doesn't, or whose content can't be projected (a
/// trashed page only has to read back, to be restored); a map whose view can't be built. Pages are
/// projected as the derive service does it ([`ContentInputs`]), once each, so the scan grows with
/// the size of the campaign, not with its square. Only the listing queries failing fails the scan.
/// It runs on reader connections, so the install can scan the live database while the server
/// runs, as a baseline for the new version's preflight.
pub async fn scan(db: &Db) -> Result<Scan, sqlx::Error> {
    let mut conn = db.reader.acquire().await?;
    let viewer = first_dm(&mut conn).await?;
    let key = ViewerKey::dm();
    // A map view shows DMs the progress of image processing, of which a scan has none.
    let jobs = MapJobs::new();
    let mut scan = Scan::default();
    for universe in universes::list_visible(&mut *conn, &key).await? {
        let id = universe.id;
        if let Err(err) = universe.into_record() {
            unreadable("universe", id, &err);
            scan.unreadable += 1;
        }
        for node in pages::skeleton(&mut *conn, id).await? {
            match read_page(&mut conn, &viewer, node.id).await {
                // Gone since it was listed: the live database changes meanwhile.
                Ok(false) => {}
                Ok(true) => scan.pages += 1,
                Err(err) => {
                    unreadable("page", node.id, &err);
                    scan.pages += 1;
                    scan.unreadable += 1;
                }
            }
        }
        for map in maps::list_visible(&mut *conn, &key, id).await? {
            match map_view(&mut conn, &jobs, &viewer, map.id).await {
                Ok(_) => scan.maps += 1,
                Err(err) if err.code() == "not_found" => {}
                Err(err) => {
                    unreadable("map", map.id, &err);
                    scan.maps += 1;
                    scan.unreadable += 1;
                }
            }
        }
    }
    Ok(scan)
}

/// Reads the page `id` and projects its content for `viewer` (a DM, who sees every page out of
/// the trash). False when it is gone.
async fn read_page(conn: &mut sqlx::SqliteConnection, viewer: &Viewer, id: Uuid) -> Result<bool, ApiError> {
    let Some(inputs) = ContentInputs::load(conn, id).await? else {
        return Ok(false);
    };
    if inputs.page.deleted || project_content(viewer, &inputs.page, &inputs.context()).is_some() {
        return Ok(true);
    }
    Err(ApiError::internal(
        "a DM's projection of a page out of the trash is empty",
    ))
}

/// The first active DM, as listed in Admin → Users; a DM without an account if there is none.
async fn first_dm(conn: &mut sqlx::SqliteConnection) -> Result<Viewer, sqlx::Error> {
    let dm = users::list(&mut *conn)
        .await?
        .into_iter()
        .find(|user| user.active && Role::parse(&user.role) == Some(Role::Dm))
        .map_or(Uuid::nil(), |user| user.id);
    Ok(Viewer::new(dm, Role::Dm))
}

fn unreadable(what: &'static str, id: Uuid, err: &ApiError) {
    tracing::warn!(%id, what, ?err, "the preflight can't read this");
}

/// What `loreforge preflight` prints, as one JSON line; and what the install reads from the new
/// version's (fields a later version adds are ignored).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub ok: bool,
    pub version: String,
    pub migrations: Option<u64>,
    pub unreadable: Option<u64>,
    pub elapsed_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Report {
    fn failed(mut self, error: String) -> Self {
        self.ok = false;
        self.error = Some(error);
        self
    }
}

/// The preflight on the database file at `database`, which must exist: it is migrated in place.
pub async fn run(database: &Path) -> Report {
    let report = Report {
        ok: false,
        version: crate::version::current().to_owned(),
        migrations: None,
        unreadable: None,
        elapsed_ms: None,
        error: None,
    };
    match std::fs::metadata(database) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => return report.failed(format!("{} is not a file", database.display())),
        Err(err) => return report.failed(format!("{} can't be read: {err}", database.display())),
    }
    let before = match applied_migrations(database).await {
        Ok(count) => count,
        Err(err) => return report.failed(format!("the database can't be opened: {err}")),
    };
    let started = Instant::now();
    let db = match Db::open(database).await {
        Ok(db) => db,
        Err(err) => return report.failed(open_error(&err)),
    };
    let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let report = Report {
        elapsed_ms: Some(elapsed),
        ..report
    };
    let report = check(&db, report, before).await;
    db.close().await;
    report
}

async fn check(db: &Db, report: Report, before: u64) -> Report {
    let after = match db.writer.acquire().await {
        Ok(mut conn) => count_applied(&mut conn).await,
        Err(err) => Err(err),
    };
    let after = match after {
        Ok(count) => count,
        Err(err) => return report.failed(format!("the applied migrations can't be read: {err}")),
    };
    let report = Report {
        migrations: Some(after.saturating_sub(before)),
        ..report
    };
    let integrity: Vec<String> = match sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_all(&db.writer)
        .await
    {
        Ok(rows) => rows,
        Err(err) => return report.failed(format!("PRAGMA integrity_check failed: {err}")),
    };
    let foreign_keys = match sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&db.writer)
        .await
    {
        Ok(rows) => rows.len(),
        Err(err) => return report.failed(format!("PRAGMA foreign_key_check failed: {err}")),
    };
    let report = match scan(db).await {
        Ok(scan) => Report {
            unreadable: Some(scan.unreadable),
            ..report
        },
        Err(err) => return report.failed(format!("the scan failed: {err}")),
    };
    if integrity != ["ok"] {
        let found: Vec<&str> = integrity.iter().take(5).map(String::as_str).collect();
        return report.failed(format!("the database is damaged: {}", found.join("; ")));
    }
    if foreign_keys > 0 {
        return report.failed(format!("{foreign_keys} rows break foreign keys"));
    }
    Report { ok: true, ..report }
}

fn open_error(err: &DbError) -> String {
    format!("the database can't be opened and migrated: {err}")
}

/// How many migrations the database at `path` has applied, before it is opened for real.
async fn applied_migrations(path: &Path) -> Result<u64, sqlx::Error> {
    let mut conn = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .connect()
        .await?;
    let count = count_applied(&mut conn).await;
    let _ = conn.close().await;
    count
}

async fn count_applied(conn: &mut sqlx::SqliteConnection) -> Result<u64, sqlx::Error> {
    let table: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations'",
    )
    .fetch_one(&mut *conn)
    .await?;
    if table == 0 {
        return Ok(0);
    }
    let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
        .fetch_one(&mut *conn)
        .await?;
    Ok(u64::try_from(applied).unwrap_or(0))
}
