//! SQLite setup guarantees (ADR-011, ADR-012).

#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use common::TestApp;
use loreforge_server::db::WRITER_ACQUIRE_TIMEOUT;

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
