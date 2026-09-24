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
