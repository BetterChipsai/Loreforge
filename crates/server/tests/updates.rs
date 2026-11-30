//! Updates inside the server (ADR-141): the self-check a new version runs through its own router
//! before it confirms, and the preflight's scan of every page and map.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;

use axum::http::{Method, StatusCode};
use common::{World, dm_only, doc, everyone, paragraph};
use loreforge_server::update::{preflight, trial};

#[tokio::test]
async fn the_self_check_passes_on_the_real_router_and_wants_the_trial_s_version() {
    let world = World::new().await;
    let router = world.app.router.clone();
    trial::self_check(router.clone(), loreforge_server::version::current())
        .await
        .unwrap();

    let err = trial::self_check(router, "9.9.9").await.unwrap_err();
    assert!(err.contains("reports version") && err.contains("9.9.9"), "{err}");
}

/// Replaces stored content behind the API's back, as a release that no longer reads it would see
/// it.
async fn corrupt(world: &World, sql: &'static str, id: uuid::Uuid) {
    let result = sqlx::query(sql)
        .bind("{\"type\":\"doc\",\"content\":[{\"type\":\"no-such-node\"}]}")
        .bind(id)
        .execute(&world.app.db.writer)
        .await
        .unwrap();
    assert_eq!(result.rows_affected(), 1, "{sql}");
}

#[tokio::test]
async fn the_preflight_scan_reads_every_page_and_map_and_counts_what_it_cannot() {
    let world = World::new().await;
    let universe = world.universe("Aldmere", everyone()).await;
    let hidden = world.universe("Secrets", dm_only()).await;
    let mut pages = Vec::new();
    for (universe, title) in [(universe, "Harbor"), (universe, "Lighthouse"), (hidden, "Vault")] {
        pages.push(
            world
                .page(universe, title, dm_only(), doc(vec![paragraph(title)]), None)
                .await,
        );
    }
    let trashed = world
        .page(
            universe,
            "Old pier",
            everyone(),
            doc(vec![paragraph("Gone")]),
            None,
        )
        .await;
    let response = world
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/pages/{trashed}"),
            Some(&world.dm.cookie),
            None,
        )
        .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let map = world.map(universe, "Coast", dm_only()).await;
    world.map(hidden, "Vault plan", dm_only()).await;

    let clean = preflight::scan(&world.app.db).await.unwrap();
    assert_eq!(
        clean,
        preflight::Scan {
            pages: 4,
            maps: 2,
            unreadable: 0
        }
    );

    corrupt(&world, "UPDATE pages SET body = ? WHERE id = ?", pages[1]).await;
    corrupt(&world, "UPDATE pages SET body = ? WHERE id = ?", trashed).await;
    corrupt(&world, "UPDATE maps SET description = ? WHERE id = ?", map).await;
    let scan = preflight::scan(&world.app.db).await.unwrap();
    assert_eq!(
        scan,
        preflight::Scan {
            unreadable: 3,
            ..clean
        }
    );
    // The pages around the unreadable one still read.
    assert!(world.view(pages[0], &world.dm.cookie).await.is_some());
}

#[tokio::test]
async fn the_preflight_migrates_a_copy_and_reports_it_in_one_line() {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("copy.db");
    std::fs::write(&database, b"").unwrap();

    let report = preflight::run(&database).await;
    assert!(report.ok, "{report:?}");
    assert_eq!(report.version, loreforge_server::version::current());
    let migrations = report.migrations.unwrap();
    assert_eq!(
        migrations,
        loreforge_server::db::MIGRATOR.iter().count() as u64,
        "an empty database gets every migration"
    );
    assert_eq!(report.unreadable, Some(0));
    assert!(report.elapsed_ms.is_some());
    let line = serde_json::to_value(&report).unwrap();
    let keys: BTreeSet<&str> = line.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        BTreeSet::from(["ok", "version", "migrations", "unreadable", "elapsedMs"])
    );

    // Migrated already: nothing left to apply.
    let again = preflight::run(&database).await;
    assert!(again.ok, "{again:?}");
    assert_eq!(again.migrations, Some(0));

    let missing = preflight::run(&dir.path().join("missing.db")).await;
    assert!(!missing.ok);
    assert_eq!(
        (missing.migrations, missing.unreadable, missing.elapsed_ms),
        (None, None, None)
    );
    assert!(missing.error.unwrap().contains("missing.db"));
    assert!(!dir.path().join("missing.db").exists(), "never created");

    std::fs::write(dir.path().join("garbage.db"), vec![0x5a; 8192]).unwrap();
    let garbage = preflight::run(&dir.path().join("garbage.db")).await;
    assert!(!garbage.ok, "{garbage:?}");
}

/// A router standing in for a release whose health check answers `health` and whose `/` answers
/// `page`, each a status, a content type and a body. Not the app's: its routes are plain.
#[allow(clippy::disallowed_methods)]
fn stand_in(
    health: (u16, &'static str, &'static str),
    page: (u16, &'static str, &'static str),
) -> axum::Router {
    use axum::http::header::CONTENT_TYPE;
    use axum::response::IntoResponse;
    let answer = |(status, content_type, body): (u16, &'static str, &'static str)| {
        move || async move {
            (
                StatusCode::from_u16(status).unwrap(),
                [(CONTENT_TYPE, content_type)],
                body,
            )
                .into_response()
        }
    };
    axum::Router::new()
        .route("/api/v1/health", axum::routing::get(answer(health)))
        .route("/", axum::routing::get(answer(page)))
}

#[tokio::test]
async fn the_self_check_wants_a_healthy_server_that_serves_its_page() {
    const HEALTHY: (u16, &str, &str) = (200, "application/json", r#"{"version":"9.9.9"}"#);
    const PAGE: (u16, &str, &str) = (200, "text/html; charset=utf-8", "<!doctype html>");
    trial::self_check(stand_in(HEALTHY, PAGE), "9.9.9").await.unwrap();
    for (health, page, says) in [
        (
            (503, "application/json", r#"{"version":"9.9.9"}"#),
            PAGE,
            "/api/v1/health answered 503",
        ),
        ((200, "application/json", "not json"), PAGE, "isn't JSON"),
        (
            (200, "text/plain", r#"{"version":"9.9.9"}"#),
            PAGE,
            "answered text/plain",
        ),
        (
            HEALTHY,
            (200, "application/json", "{}"),
            "/ answered 200 OK application/json",
        ),
        (HEALTHY, (404, "text/html", ""), "/ answered 404"),
    ] {
        let err = trial::self_check(stand_in(health, page), "9.9.9")
            .await
            .unwrap_err();
        assert!(err.contains(says), "{err}");
    }
}

/// A migrated copy of an empty database, and its path.
async fn migrated() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let database = dir.path().join("copy.db");
    std::fs::write(&database, b"").unwrap();
    assert!(preflight::run(&database).await.ok);
    (dir, database)
}

/// Runs `sql` on the database at `path` on a connection of its own, foreign keys off.
async fn tamper(path: &std::path::Path, sql: &[&'static str]) {
    use sqlx::{ConnectOptions, Executor};
    let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(path)
        .foreign_keys(false)
        .connect()
        .await
        .unwrap();
    for statement in sql {
        conn.execute(*statement).await.unwrap();
    }
    sqlx::Connection::close(conn).await.unwrap();
}

#[tokio::test]
async fn the_preflight_fails_on_broken_foreign_keys() {
    let (_dir, database) = migrated().await;
    tamper(
        &database,
        &[
            "CREATE TABLE lf_parent (id INTEGER PRIMARY KEY)",
            "CREATE TABLE lf_child (parent INTEGER REFERENCES lf_parent (id))",
            "INSERT INTO lf_child (parent) VALUES (42)",
        ],
    )
    .await;
    let report = preflight::run(&database).await;
    assert!(!report.ok, "{report:?}");
    assert_eq!(report.error.as_deref(), Some("1 rows break foreign keys"));
    assert_eq!(report.unreadable, Some(0), "the scan still ran");
    assert_eq!(report.migrations, Some(0));
}

#[tokio::test]
async fn the_preflight_fails_on_a_damaged_database() {
    let (_dir, database) = migrated().await;
    // An index that no longer matches its table: what `integrity_check` is there to find.
    tamper(
        &database,
        &[
            "CREATE TABLE lf_damaged (a, b)",
            "CREATE INDEX lf_damaged_a ON lf_damaged (a)",
            "INSERT INTO lf_damaged VALUES (1, 10), (2, 20), (3, 30)",
            "PRAGMA writable_schema = ON",
            "UPDATE sqlite_schema SET sql = 'CREATE INDEX lf_damaged_a ON lf_damaged (b)' WHERE name = 'lf_damaged_a'",
        ],
    )
    .await;
    let report = preflight::run(&database).await;
    assert!(!report.ok, "{report:?}");
    let error = report.error.unwrap();
    assert!(error.starts_with("the database is damaged: "), "{error}");
}

#[tokio::test]
async fn a_command_reaching_the_database_during_a_trial_is_refused_before_it_opens_it() {
    use loreforge_server::update::launch_state::{self, LaunchState, Trial};
    use loreforge_server::update::layout::{Layout, ReleaseVersion};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_str().unwrap().to_owned();
    let config = loreforge_server::config::Config::from_lookup(|key| match key {
        "DATA_DIR" => Some(data.clone()),
        "PUBLIC_URL" => Some("http://localhost:8080".to_owned()),
        _ => None,
    })
    .unwrap();
    loreforge_server::commands::open_for_command(&config)
        .await
        .unwrap()
        .close()
        .await;

    let layout = Layout::new(dir.path());
    std::fs::create_dir(layout.updates()).unwrap();
    let version = ReleaseVersion::parse("9.9.9").unwrap();
    launch_state::write(
        &layout,
        &LaunchState {
            active: None,
            trial: Some(Trial {
                version,
                from: None,
                attempts: 1,
                deadline_secs: 600,
                started_at: 0,
            }),
            rolled_back: None,
        },
    )
    .unwrap();
    std::fs::remove_file(config.database_path()).unwrap();
    let Err(err) = loreforge_server::commands::open_for_command(&config).await else {
        panic!("a command opened the database while a trial was pending");
    };
    assert_eq!(
        err.to_string(),
        loreforge_server::update::launcher::UPDATE_IN_PROGRESS
    );
    assert!(!config.database_path().exists(), "never opened");
}
