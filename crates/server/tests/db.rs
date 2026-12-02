//! SQLite setup guarantees (ADR-011, ADR-012).

#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use common::TestApp;
use loreforge_domain::brand::brand;
use loreforge_server::config::DATABASE_FILE;
use loreforge_server::db::{Db, DbError, WRITER_ACQUIRE_TIMEOUT};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

#[tokio::test]
async fn pools_use_wal_and_foreign_keys() {
    let app = TestApp::new().await;
    for pool in [&app.db.writer, &app.db.reader] {
        let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
        let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(fk, 1);
    }
}

#[tokio::test]
async fn reader_connections_are_read_only() {
    let app = TestApp::new().await;
    let result = sqlx::query("INSERT INTO instance_meta (key, value) VALUES ('probe', 'x')")
        .execute(&app.db.reader)
        .await;
    let message = result.expect_err("readers must not write").to_string();
    assert!(message.to_lowercase().contains("readonly"), "{message}");

    sqlx::query("INSERT INTO instance_meta (key, value) VALUES ('probe', 'x')")
        .execute(&app.db.writer)
        .await
        .unwrap();
}

#[tokio::test]
async fn nested_writer_acquisition_fails_fast() {
    let app = TestApp::new().await;
    let _held = app.db.writer.acquire().await.unwrap();
    let started = Instant::now();
    let second = app.db.writer.acquire().await;
    assert!(matches!(second, Err(sqlx::Error::PoolTimedOut)), "{second:?}");
    assert!(started.elapsed() < WRITER_ACQUIRE_TIMEOUT + Duration::from_secs(2));
}

/// A shutdown stops waiting for `close` when a request it gave up on still holds a connection.
/// Neither pool may stay open then, or that request could still start a write.
#[tokio::test]
async fn closing_closes_both_pools_even_when_a_reader_is_still_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join(DATABASE_FILE)).await.unwrap();
    let held = db.reader.acquire().await.unwrap();

    let waited = tokio::time::timeout(Duration::from_millis(200), db.close()).await;
    assert!(waited.is_err(), "close waits for the reader in use");
    assert!(db.reader.is_closed());
    assert!(db.writer.is_closed(), "the writer closed too");
    assert!(matches!(db.write().await, Err(sqlx::Error::PoolClosed)));

    drop(held);
    tokio::time::timeout(Duration::from_secs(5), db.close())
        .await
        .expect("close returns once the reader is back");
}

#[tokio::test]
async fn the_page_tree_is_read_from_its_covering_index() {
    // Every tree view reads these columns (repo::pages::skeleton) for all of a universe's pages.
    // Read from the table, each row walks its body's overflow pages: about six times slower at
    // 5,000 pages (ADR-131).
    let app = TestApp::new().await;
    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "EXPLAIN QUERY PLAN SELECT id, parent_id, kind, title, slug, audience_kind, audience_players,
                deleted_at FROM pages WHERE universe_id = x'00'",
    )
    .fetch_all(&app.db.reader)
    .await
    .unwrap();
    let details: Vec<&str> = plan.iter().map(|(_, _, _, detail)| detail.as_str()).collect();
    assert_eq!(
        details,
        ["SEARCH pages USING COVERING INDEX pages_skeleton (universe_id=?)"]
    );
}

#[tokio::test]
async fn a_database_migrated_by_a_newer_version_is_refused_with_a_clear_message() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DATABASE_FILE);
    let db = Db::open(&path).await.unwrap();
    // What a newer version leaves behind: a migration this binary doesn't have.
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
         VALUES (99990101000000, 'from a newer version', TRUE, x'00', 0)",
    )
    .execute(&db.writer)
    .await
    .unwrap();
    db.close().await;

    let err = Db::open(&path).await.expect_err("a newer database is refused");
    assert!(
        matches!(
            err,
            DbError::NewerDatabase {
                version: 99_990_101_000_000
            }
        ),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        format!(
            "the database was migrated by a newer version of {} (migration 99990101000000 is \
             unknown to version {}): run that newer version again, or restore a backup made with \
             this one",
            brand().product_name,
            loreforge_server::version::current()
        )
    );

    // Refusing changed nothing: the newer version still finds its migration.
    let raw = SqlitePoolOptions::new()
        .connect_with(SqliteConnectOptions::new().filename(&path).read_only(true))
        .await
        .unwrap();
    let newest: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&raw)
        .await
        .unwrap();
    raw.close().await;
    assert_eq!(newest, 99_990_101_000_000);
}

/// What a newer version opened, an older one refuses: a newer release may change stored data
/// without a migration (a stored format written lazily, a new page kind), and older code must not
/// read and write it. A version that opens the database records itself as the newest.
#[tokio::test]
async fn a_database_a_newer_version_opened_is_refused_even_without_a_new_migration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(DATABASE_FILE);
    let current = loreforge_server::version::current();
    let db = Db::open(&path).await.unwrap();
    let opened_by = |db: &Db| {
        let reader = db.reader.clone();
        async move {
            sqlx::query_scalar::<_, String>("SELECT value FROM instance_meta WHERE key = ?")
                .bind(loreforge_server::db::OPENED_BY_KEY)
                .fetch_optional(&reader)
                .await
                .unwrap()
        }
    };
    assert_eq!(opened_by(&db).await.as_deref(), Some(current));
    let set = |value: &'static str| {
        let writer = db.writer.clone();
        async move {
            sqlx::query("UPDATE instance_meta SET value = ? WHERE key = ?")
                .bind(value)
                .bind(loreforge_server::db::OPENED_BY_KEY)
                .execute(&writer)
                .await
                .unwrap();
        }
    };
    // An older version, or a value that isn't a version, is replaced by this one.
    for older in ["0.0.1", "not a version"] {
        set(older).await;
        let reopened = Db::open(&path).await.unwrap();
        assert_eq!(opened_by(&reopened).await.as_deref(), Some(current), "{older}");
        reopened.close().await;
    }
    set("99.0.0").await;
    db.close().await;

    let err = Db::open(&path).await.expect_err("a newer version opened it");
    assert!(
        matches!(&err, DbError::OpenedByNewer { version } if version == "99.0.0"),
        "{err:?}"
    );
    assert_eq!(
        err.to_string(),
        format!(
            "the database was opened by version 99.0.0 of {}, which is newer than this version \
             ({current}): run version 99.0.0 or newer, or restore a backup made with this one",
            brand().product_name,
        )
    );

    // Refusing changed nothing.
    let raw = SqlitePoolOptions::new()
        .connect_with(SqliteConnectOptions::new().filename(&path).read_only(true))
        .await
        .unwrap();
    let recorded: String = sqlx::query_scalar("SELECT value FROM instance_meta WHERE key = ?")
        .bind(loreforge_server::db::OPENED_BY_KEY)
        .fetch_one(&raw)
        .await
        .unwrap();
    raw.close().await;
    assert_eq!(recorded, "99.0.0");
}
