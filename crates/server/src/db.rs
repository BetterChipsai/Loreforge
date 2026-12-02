//! SQLite access (SPEC §2, ADR-011, ADR-012).
//!
//! One writer connection serializes all writes (`BEGIN IMMEDIATE`); a pool of read-only
//! connections serves reads. WAL mode lets readers proceed while the writer commits.

use std::path::Path;
use std::time::Duration;

use loreforge_domain::brand::brand;
use sqlx::SqlitePool;
use sqlx::migrate::{MigrateError, Migrator};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

/// How long a request waits for the single writer connection.
pub const WRITER_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);

/// Migrations embedded at compile time from `crates/server/migrations`.
pub static MIGRATOR: Migrator = sqlx::migrate!();

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("could not create the data directory {path}: {source}")]
    DataDir {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("database migration failed: {0}")]
    Migrate(#[source] MigrateError),
    /// The database has a migration this binary doesn't know: a newer version migrated it.
    #[error(
        "the database was migrated by a newer version of {product} (migration {version} is unknown \
         to version {current}): run that newer version again, or restore a backup made with this one",
        product = brand().product_name,
        current = crate::version::current()
    )]
    NewerDatabase { version: i64 },
    /// A newer version opened the database: one whose changes to stored data needed no migration
    /// would otherwise be read and written by older code ([`OPENED_BY_KEY`]).
    #[error(
        "the database was opened by version {version} of {product}, which is newer than this \
         version ({current}): run version {version} or newer, or restore a backup made with this one",
        product = brand().product_name,
        current = crate::version::current()
    )]
    OpenedByNewer { version: String },
    #[error("the bundled SQLite lacks FTS5 support: {0}")]
    Fts5Missing(#[source] sqlx::Error),
}

#[derive(Debug, Clone)]
pub struct Db {
    /// The single connection used for every write.
    pub writer: SqlitePool,
    /// Read-only connections for queries.
    pub reader: SqlitePool,
}

impl Db {
    /// Opens (creating if needed) the database, applies pending migrations and verifies FTS5.
    pub async fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| DbError::DataDir {
                path: parent.display().to_string(),
                source,
            })?;
        }

        let base = SqliteConnectOptions::new()
            .filename(path)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5))
            .pragma("temp_store", "memory");

        // A short acquire timeout turns an accidental nested writer acquisition (a deadlock with a
        // single connection) into a fast, visible error instead of a long hang (ADR-012).
        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            .acquire_timeout(WRITER_ACQUIRE_TIMEOUT)
            .connect_with(
                base.clone()
                    .create_if_missing(true)
                    .journal_mode(SqliteJournalMode::Wal)
                    .synchronous(SqliteSynchronous::Normal)
                    .optimize_on_close(true, None),
            )
            .await?;

        MIGRATOR.run(&writer).await.map_err(migrate_error)?;
        check_fts5(&writer).await?;
        record_version(&writer).await?;

        let reader = SqlitePoolOptions::new()
            .max_connections(reader_connections())
            .acquire_timeout(Duration::from_secs(10))
            .connect_with(base.read_only(true))
            .await?;

        Ok(Self { writer, reader })
    }

    /// Starts a write transaction on the single writer connection. `BEGIN IMMEDIATE` takes the
    /// write lock up front, so a concurrent CLI process waits (busy timeout) instead of failing
    /// mid-transaction (ADR-012).
    pub async fn write(&self) -> Result<sqlx::Transaction<'static, sqlx::Sqlite>, sqlx::Error> {
        self.writer.begin_with("BEGIN IMMEDIATE").await
    }

    /// Cheap query proving the database answers.
    pub async fn ping(&self) -> Result<(), sqlx::Error> {
        sqlx::query_scalar!(r#"SELECT 1 AS "one!: i64""#)
            .fetch_one(&self.reader)
            .await?;
        Ok(())
    }

    /// Closes both pools: neither hands out a connection any more, and the call returns once every
    /// connection in use has come back. Both are marked closed at once, so a caller that stops
    /// waiting (a shutdown timeout) still leaves no pool open for new work.
    pub async fn close(&self) {
        tokio::join!(self.reader.close(), self.writer.close());
    }
}

/// sqlx refuses a database with a migration it doesn't have (`VersionMissing`). That only happens
/// when a newer version migrated it, for example before going back to an older image, so say so.
fn migrate_error(err: MigrateError) -> DbError {
    match err {
        MigrateError::VersionMissing(version) => DbError::NewerDatabase { version },
        other => DbError::Migrate(other),
    }
}

/// The key in `instance_meta` holding the newest version that opened the database.
pub const OPENED_BY_KEY: &str = "opened_by_version";

/// Refuses a database a newer version opened, and otherwise records this version as the newest
/// that opened it. A migration already keeps an older version away from a newer schema
/// ([`DbError::NewerDatabase`]); this also keeps it away from data a newer version changed without
/// one (a stored format written lazily, a new page kind), whichever way it got here: an older
/// image's binary run when an installed update can't be started, or an older image pulled by
/// hand. A rollback restores a snapshot taken before the update ran, which still names the
/// version before it.
async fn record_version(pool: &SqlitePool) -> Result<(), DbError> {
    let Ok(current) = semver::Version::parse(crate::version::current()) else {
        return Ok(());
    };
    // Read first: a version that opened it before (every command, every start) writes nothing.
    if newest_opened(pool, &current).await? == std::cmp::Ordering::Equal {
        return Ok(());
    }
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    if newest_opened(&mut *tx, &current).await? == std::cmp::Ordering::Less {
        sqlx::query(
            "INSERT INTO instance_meta (key, value) VALUES (?, ?)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        )
        .bind(OPENED_BY_KEY)
        .bind(current.to_string())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// How the version recorded as the newest that opened the database compares with `current`
/// (`Less` when none is, or one that doesn't read as a version: only this server writes it), or
/// [`DbError::OpenedByNewer`].
async fn newest_opened<'c, E>(executor: E, current: &semver::Version) -> Result<std::cmp::Ordering, DbError>
where
    E: sqlx::Executor<'c, Database = sqlx::Sqlite>,
{
    let stored: Option<String> = sqlx::query_scalar("SELECT value FROM instance_meta WHERE key = ?")
        .bind(OPENED_BY_KEY)
        .fetch_optional(executor)
        .await?;
    let Some(stored) = stored
        .as_deref()
        .and_then(|text| semver::Version::parse(text).ok())
    else {
        return Ok(std::cmp::Ordering::Less);
    };
    match stored.cmp_precedence(current) {
        std::cmp::Ordering::Greater => Err(DbError::OpenedByNewer {
            version: stored.to_string(),
        }),
        ordering => Ok(ordering),
    }
}

fn reader_connections() -> u32 {
    std::thread::available_parallelism().map_or(4, |n| u32::try_from(n.get()).unwrap_or(8).clamp(2, 8))
}

/// Search (SPEC §7) depends on FTS5; refuse to start without it rather than fail later.
async fn check_fts5(pool: &SqlitePool) -> Result<(), DbError> {
    let mut conn = pool.acquire().await?;
    sqlx::query("CREATE VIRTUAL TABLE IF NOT EXISTS temp.fts5_self_check USING fts5(x)")
        .execute(&mut *conn)
        .await
        .map_err(DbError::Fts5Missing)?;
    sqlx::query("DROP TABLE temp.fts5_self_check")
        .execute(&mut *conn)
        .await?;
    Ok(())
}
