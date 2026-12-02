//! Updates inside the server: checks of GitHub against an in-process fake (ADR-139), the
//! self-check a new version runs through its own router before it confirms, and the preflight's
//! scan of every page and map (ADR-141).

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
    const HTML: &str = "text/html; charset=utf-8";
    const PAGE: (u16, &str, &str) = (
        200,
        HTML,
        "<!doctype html><head><meta name=\"csp-nonce\" content=\"abc\">\
         <meta name=\"loreforge-version\" content=\"9.9.9\"></head>",
    );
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
        (
            HEALTHY,
            (200, HTML, "<!doctype html><head></head>"),
            "/ names no version",
        ),
        (
            HEALTHY,
            (
                200,
                HTML,
                "<head><meta name=\"loreforge-version\" content=\"9.9.8\"></head>",
            ),
            "/ names version 9.9.8, not 9.9.9",
        ),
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

/// The reasons an install can fail (`FailReason`) or be rolled back for (`RollbackReason`) reach
/// the Updates page as plain strings, so nothing typed ties them to the page's copy: every one
/// needs a sentence under `admin.updates.result` in both languages (the web's own lists in
/// `web/src/api/updates.ts` are checked against those keys in `UpdatesPage.test.tsx`).
#[test]
fn every_failure_and_rollback_reason_has_copy_on_the_updates_page() {
    use loreforge_server::update::apply::FailReason;
    use loreforge_server::update::launch_state::RollbackReason;

    let failures = [
        FailReason::Interrupted,
        FailReason::Unavailable,
        FailReason::Unverified,
        FailReason::Storage,
        FailReason::Noexec,
        FailReason::Baseline,
        FailReason::Preflight,
        FailReason::PreflightTimeout,
        FailReason::MigrationTooLong,
        FailReason::Backup,
        FailReason::Busy,
        FailReason::SnapshotFailed,
    ];
    let rollbacks = [
        RollbackReason::DidNotStart,
        RollbackReason::Unverified,
        RollbackReason::ExecFailed,
    ];
    // A reason added to either enum doesn't compile here until it is listed above.
    for reason in failures {
        match reason {
            FailReason::Interrupted
            | FailReason::Unavailable
            | FailReason::Unverified
            | FailReason::Storage
            | FailReason::Noexec
            | FailReason::Baseline
            | FailReason::Preflight
            | FailReason::PreflightTimeout
            | FailReason::MigrationTooLong
            | FailReason::Backup
            | FailReason::Busy
            | FailReason::SnapshotFailed => {}
        }
    }
    for reason in rollbacks {
        match reason {
            RollbackReason::DidNotStart | RollbackReason::Unverified | RollbackReason::ExecFailed => {}
        }
    }

    let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/src/i18n/locales");
    for language in ["en", "de"] {
        let path = locales.join(language).join("common.json");
        let copy: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let result = &copy["admin"]["updates"]["result"];
        let failure_keys: BTreeSet<&str> = failures.iter().map(|reason| reason.as_str()).collect();
        let listed: BTreeSet<&str> = result["failure"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(listed, failure_keys, "{language}: admin.updates.result.failure");
        let rollback_keys: BTreeSet<String> = rollbacks
            .iter()
            .map(|reason| serde_json::to_value(reason).unwrap().as_str().unwrap().to_owned())
            .collect();
        let listed: BTreeSet<String> = result["rollback"].as_object().unwrap().keys().cloned().collect();
        assert_eq!(listed, rollback_keys, "{language}: admin.updates.result.rollback");
    }
}

// ---- Checks of GitHub (ADR-139), against a fake GitHub on this machine ---------------------------

mod checks {
    use std::collections::HashMap;
    use std::convert::Infallible;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::body::{Body, Bytes};
    use axum::extract::{Request, State};
    use axum::http::{HeaderMap, Method, Response, StatusCode};
    use axum::response::IntoResponse;
    use futures_util::StreamExt as _;
    use loreforge_server::update::Updates;
    use loreforge_server::update::github::{Caps, ReleaseSource, SIGNATURE_FILE};
    use loreforge_server::update::keys::{ReleaseKey, TrustRoots};
    use loreforge_server::update::layout::Layout;
    use loreforge_server::update::space::HEADROOM;
    use loreforge_server::update::status::{self, Available, LastResult, ResultKind};
    use loreforge_server::{clock, version};
    use serde_json::{Value, json};

    use super::common::{Actor, TestApp, assert_error, body_json, header};

    const LATEST: &str = "/repos/BetterChipsai/Loreforge/releases/latest";
    const NOTES: &str = "Signed notes.\n\n- Maps load faster.\n\tIndented.";
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;
    const HOUR_MS: i64 = 60 * 60 * 1000;

    fn file(tag: &str, name: &str) -> String {
        format!("/BetterChipsai/Loreforge/releases/download/{tag}/{name}")
    }

    /// A throwaway minisign key standing in for the owner's release key.
    struct Key(minisign::KeyPair);

    impl Key {
        fn new() -> Self {
            Self(minisign::KeyPair::generate_unencrypted_keypair().unwrap())
        }

        fn roots(&self) -> TrustRoots {
            TrustRoots::new([ReleaseKey::parse(&self.0.pk.to_base64()).unwrap()], [])
        }

        fn sign(&self, data: &[u8], trusted_comment: &str) -> Vec<u8> {
            minisign::sign(Some(&self.0.pk), &self.0.sk, data, Some(trusted_comment), None)
                .unwrap()
                .to_string()
                .into_bytes()
        }
    }

    fn sourcebooks_contract() -> u32 {
        #[cfg(feature = "rag")]
        {
            loreforge_server::rag::CONTRACT_VERSION
        }
        #[cfg(not(feature = "rag"))]
        {
            1
        }
    }

    /// The manifest of a release this server could install: every target and variant, its runtime
    /// and contract.
    fn release(version: &str) -> Value {
        let assets: Vec<Value> = [
            ("x86_64-linux-gnu", "base"),
            ("aarch64-linux-gnu", "base"),
            ("x86_64-linux-gnu", "rag"),
            ("aarch64-linux-gnu", "rag"),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (target, variant))| {
            json!({
                "target": target, "variant": variant,
                "file": format!("loreforge-{version}-{target}-{variant}.gz"),
                "size": 20_000_000 + index, "sha256": format!("{index:02x}").repeat(32),
                "binarySize": 60_000_000 + index, "binarySha256": format!("{:02x}", index + 8).repeat(32),
            })
        })
        .collect();
        json!({
            "format": "loreforge-release", "formatVersion": 1, "product": "Loreforge",
            "version": version, "tag": format!("v{version}"), "publishedAt": 1_764_400_000_000_i64,
            "notes": NOTES, "runtime": version::RUNTIME, "requiresLauncher": 1,
            "sourcebooksContract": sourcebooks_contract(),
            "imageRequired": {"base": null, "rag": null},
            "assets": assets, "keyEndorsements": [],
        })
    }

    /// What the fake answers on one path.
    #[derive(Clone)]
    struct Answer {
        status: StatusCode,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
        /// Sent in pieces without a length, so only reading it shows its size.
        chunked: bool,
        /// Its first piece sent, then nothing more, ever.
        stalls: bool,
    }

    impl Answer {
        fn new(status: StatusCode, body: impl Into<Vec<u8>>) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: body.into(),
                chunked: false,
                stalls: false,
            }
        }

        fn json(value: &Value) -> Self {
            Self::new(StatusCode::OK, serde_json::to_vec(value).unwrap())
                .with("content-type", "application/json")
        }

        fn redirect(to: &str) -> Self {
            Self::new(StatusCode::FOUND, "").with("location", to)
        }

        fn with(mut self, name: &'static str, value: &str) -> Self {
            self.headers.push((name, value.to_owned()));
            self
        }

        fn chunked(mut self) -> Self {
            self.chunked = true;
            self
        }

        fn stalls(mut self) -> Self {
            self.stalls = true;
            self
        }
    }

    /// A request the fake received.
    struct Seen {
        path: String,
        headers: HeaderMap,
    }

    /// GitHub as far as a check sees it: the API's latest release and the release files, with
    /// `ETag`s answered by 304. It answers 404 to anything it wasn't told.
    #[derive(Default)]
    struct Fake {
        answers: Mutex<HashMap<String, Answer>>,
        seen: Mutex<Vec<Seen>>,
        delay: Mutex<Duration>,
    }

    impl Fake {
        fn answer(&self, path: &str, answer: Answer) {
            self.answers.lock().unwrap().insert(path.to_owned(), answer);
        }

        fn remove(&self, path: &str) {
            self.answers.lock().unwrap().remove(path);
        }

        /// The API names `tag` as the latest release, with release text no check may show.
        fn latest(&self, tag: &str) {
            self.answer(
                LATEST,
                Answer::json(&json!({
                    "tag_name": tag, "name": "Release page title",
                    "body": "Release page text, which anyone with write access can edit.",
                    "draft": false, "prerelease": false, "assets": [],
                }))
                .with("etag", &format!("W/\"{tag}\"")),
            );
        }

        /// Publishes `manifest`, signed by `key`, as the latest release.
        fn publish(&self, key: &Key, manifest: &Value) {
            let version = manifest["version"].as_str().unwrap();
            let tag = format!("v{version}");
            self.publish_files(&tag, key, manifest, &format!("loreforge-release {version}"));
            self.latest(&tag);
        }

        fn publish_files(&self, tag: &str, key: &Key, manifest: &Value, trusted_comment: &str) {
            let bytes = serde_json::to_vec_pretty(manifest).unwrap();
            let signature = key.sign(&bytes, trusted_comment);
            self.answer(
                &file(tag, "loreforge-release.json"),
                Answer::new(StatusCode::OK, bytes),
            );
            self.answer(&file(tag, SIGNATURE_FILE), Answer::new(StatusCode::OK, signature));
        }

        fn requests(&self) -> usize {
            self.seen.lock().unwrap().len()
        }

        fn count(&self, path: &str) -> usize {
            self.seen
                .lock()
                .unwrap()
                .iter()
                .filter(|seen| seen.path == path)
                .count()
        }

        /// The headers of the last request to `path`.
        fn last_headers(&self, path: &str) -> HeaderMap {
            let seen = self.seen.lock().unwrap();
            seen.iter()
                .rev()
                .find(|seen| seen.path == path)
                .unwrap()
                .headers
                .clone()
        }
    }

    async fn serve(State(fake): State<Arc<Fake>>, request: Request) -> Response<Body> {
        let path = request.uri().path().to_owned();
        fake.seen.lock().unwrap().push(Seen {
            path: path.clone(),
            headers: request.headers().clone(),
        });
        let delay = *fake.delay.lock().unwrap();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let Some(answer) = fake.answers.lock().unwrap().get(&path).cloned() else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let etag = answer
            .headers
            .iter()
            .find(|(name, _)| *name == "etag")
            .map(|(_, value)| value);
        let asked = request
            .headers()
            .get("if-none-match")
            .and_then(|value| value.to_str().ok());
        if let Some(etag) = etag
            && asked == Some(etag.as_str())
        {
            return (StatusCode::NOT_MODIFIED, [("etag", etag.clone())]).into_response();
        }
        let body = if answer.stalls {
            let first = Bytes::copy_from_slice(&answer.body[..answer.body.len().min(1024)]);
            let rest = futures_util::stream::pending::<Result<Bytes, Infallible>>();
            Body::from_stream(futures_util::stream::iter([Ok(first)]).chain(rest))
        } else if answer.chunked {
            let pieces: Vec<Result<Bytes, Infallible>> = answer
                .body
                .chunks(8 * 1024)
                .map(|piece| Ok(Bytes::copy_from_slice(piece)))
                .collect();
            Body::from_stream(futures_util::stream::iter(pieces))
        } else {
            Body::from(answer.body)
        };
        let mut response = Response::builder().status(answer.status);
        for (name, value) in &answer.headers {
            response = response.header(*name, value);
        }
        response.body(body).unwrap()
    }

    /// Starts a fake GitHub on a free local port: its base URL.
    #[allow(clippy::disallowed_methods)]
    async fn start(fake: Arc<Fake>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = axum::Router::new().fallback(serve).with_state(fake);
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{address}")
    }

    struct Setup {
        app: TestApp,
        dm: Actor,
        fake: Arc<Fake>,
        base: String,
        key: Key,
    }

    async fn setup() -> Setup {
        setup_with(&[]).await
    }

    async fn setup_with(env: &[(&str, &str)]) -> Setup {
        let fake = Arc::new(Fake::default());
        let base = start(fake.clone()).await;
        let key = Key::new();
        let app = TestApp::with_env(env).await;
        app.state
            .updates
            .use_source(ReleaseSource::serving(&base, key.roots()).unwrap());
        let dm = app.setup_dm("gamemaster").await;
        Setup {
            app,
            dm,
            fake,
            base,
            key,
        }
    }

    impl Setup {
        async fn check(&self) -> Response<Body> {
            self.app
                .call(
                    Method::POST,
                    "/api/v1/admin/updates/check",
                    Some(&self.dm.cookie),
                    None,
                )
                .await
        }

        /// A check that must succeed: the status it answers.
        async fn checked(&self) -> Value {
            let response = self.check().await;
            assert_eq!(response.status(), StatusCode::OK);
            body_json(response).await
        }

        async fn status(&self) -> Value {
            let response = self.app.get_as("/api/v1/admin/updates", &self.dm.cookie).await;
            assert_eq!(response.status(), StatusCode::OK);
            body_json(response).await
        }

        /// The next check asks GitHub again, whenever the last was.
        fn again(&self) {
            self.app.state.updates.set_min_check_interval(Duration::ZERO);
        }

        fn layout(&self) -> Layout {
            Layout::new(&self.app.state.config.data_dir)
        }

        fn release_url(&self, tag: &str) -> String {
            format!("{}/BetterChipsai/Loreforge/releases/tag/{tag}", self.base)
        }
    }

    fn current_tag() -> String {
        format!("v{}", version::current())
    }

    /// `value` without the free space, which other tests change meanwhile.
    fn steady(mut value: Value) -> Value {
        if let Some(available) = value.get_mut("available").and_then(Value::as_object_mut) {
            available.remove("freeBytes");
        }
        if let Some(object) = value.as_object_mut() {
            object.remove("freeBytes");
        }
        value
    }

    #[tokio::test]
    async fn the_running_version_is_the_latest() {
        let setup = setup().await;
        for tag in [current_tag(), "v0.0.1".to_owned()] {
            setup.again();
            setup.fake.latest(&tag);
            let view = setup.checked().await;
            assert_eq!(view["lastCheck"]["outcome"], "upToDate", "{tag}");
            assert!(view.get("available").is_none(), "{view}");
        }
        // Only the API was asked: no manifest of a release that isn't newer.
        assert_eq!(setup.fake.requests(), 2);
        assert_eq!(setup.fake.count(LATEST), 2);
    }

    #[tokio::test]
    async fn a_newer_release_is_offered_with_the_notes_of_its_signed_manifest() {
        let setup = setup().await;
        setup.fake.publish(&setup.key, &release("9.9.9"));
        let checked = setup.checked().await;
        let available = &checked["available"];
        assert_eq!(available["version"], "9.9.9");
        assert_eq!(available["notes"], NOTES, "never GitHub's release text");
        assert_eq!(available["publishedAt"], 1_764_400_000_000_i64);
        assert_eq!(available["releaseUrl"], setup.release_url("v9.9.9"));
        assert!(available.get("blockedBy").is_none(), "{available}");
        let required = available["requiredFreeBytes"].as_u64().unwrap();
        assert!(required >= 20_000_000 + 60_000_000 + HEADROOM, "{required}");
        if cfg!(unix) {
            assert!(available["freeBytes"].as_u64().is_some(), "{available}");
        }
        assert_eq!(checked["lastCheck"]["outcome"], "available");
        assert_eq!(
            steady(setup.status().await),
            steady(checked.clone()),
            "the status says what the check said"
        );

        // One request each: the API, the manifest and its signature, and nothing else.
        assert_eq!(setup.fake.requests(), 3);
        for path in [
            LATEST.to_owned(),
            file("v9.9.9", "loreforge-release.json"),
            file("v9.9.9", SIGNATURE_FILE),
        ] {
            assert_eq!(setup.fake.count(&path), 1, "{path}");
            let headers = setup.fake.last_headers(&path);
            assert_eq!(headers["user-agent"], "Loreforge-updater", "{path}");
            for private in ["cookie", "authorization", "referer", "origin", "x-view-as"] {
                assert!(headers.get(private).is_none(), "{path} sent {private}");
            }
        }
        let api = setup.fake.last_headers(LATEST);
        assert_eq!(api["accept"], "application/vnd.github+json");
        assert_eq!(api["x-github-api-version"], "2022-11-28");
        assert!(api.get("if-none-match").is_none());
    }

    #[tokio::test]
    async fn drafts_pre_releases_and_other_tags_are_not_releases() {
        let setup = setup().await;
        setup.fake.publish(&setup.key, &release("9.9.9"));
        let mut asked = 0;
        for latest in [
            json!({"tag_name": "v9.9.9", "prerelease": true}),
            json!({"tag_name": "v9.9.9", "draft": true}),
            json!({"tag_name": "v9.9.9-rc.1"}),
            json!({"tag_name": "9.9.9"}),
            json!({"tag_name": "v09.9.9"}),
            json!({"tag_name": "nightly"}),
            json!({"tag_name": "v9.9.9/../../x"}),
        ] {
            setup.again();
            setup.fake.answer(LATEST, Answer::json(&latest));
            let view = setup.checked().await;
            asked += 1;
            assert_eq!(view["lastCheck"]["outcome"], "upToDate", "{latest}");
            assert!(view.get("available").is_none(), "{latest}");
            assert_eq!(setup.fake.requests(), asked, "only the API was asked: {latest}");
        }
        // An answer that isn't a release can't be read.
        for broken in [
            json!({"name": "no tag"}),
            json!(["v9.9.9"]),
            json!({"tag_name": 9}),
        ] {
            setup.again();
            setup.fake.answer(LATEST, Answer::json(&broken));
            assert_error(
                setup.check().await,
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
            )
            .await;
        }
    }

    #[tokio::test]
    async fn without_any_release_the_running_version_is_the_latest() {
        let setup = setup().await;
        let view = setup.checked().await;
        assert_eq!(view["lastCheck"]["outcome"], "upToDate");
        assert_eq!(setup.fake.count(LATEST), 1);
    }

    #[tokio::test]
    async fn an_unchanged_answer_is_not_sent_again() {
        let setup = setup().await;
        setup.fake.publish(&setup.key, &release("9.9.9"));
        let first = setup.checked().await;
        setup.again();
        let second = setup.checked().await;
        assert_eq!(
            steady(second["available"].clone()),
            steady(first["available"].clone())
        );
        assert_eq!(
            setup.fake.last_headers(LATEST)["if-none-match"],
            "W/\"v9.9.9\"",
            "the ETag went back"
        );
        // The fake answered 304 (it has the same ETag); the manifest was verified again.
        assert_eq!(setup.fake.count(file("v9.9.9", SIGNATURE_FILE).as_str()), 2);

        // The ETag is remembered in status.json, with the tag it stood for.
        let stored = status::read(&setup.layout());
        let latest = stored.latest.unwrap();
        assert_eq!(latest.etag, "W/\"v9.9.9\"");
        assert_eq!(latest.tag.as_deref(), Some("v9.9.9"));

        // A new release changes the answer, and its ETag.
        setup.again();
        setup.fake.publish(&setup.key, &release("9.9.10"));
        assert_eq!(setup.checked().await["available"]["version"], "9.9.10");
        // No release any more: the ETag is forgotten.
        setup.again();
        setup.fake.remove(LATEST);
        let view = setup.checked().await;
        assert_eq!(view["lastCheck"]["outcome"], "upToDate");
        assert!(view.get("available").is_none());
        assert_eq!(status::read(&setup.layout()).latest, None);
    }

    #[tokio::test]
    async fn a_release_that_does_not_verify_is_not_offered() {
        let setup = setup().await;
        let stranger = Key::new();
        let good = release("9.9.9");
        let tag = "v9.9.9";
        let manifest_path = file(tag, "loreforge-release.json");
        let signature_path = file(tag, SIGNATURE_FILE);
        type Breaks<'a> = Box<dyn Fn(&Fake) + 'a>;
        let cases: Vec<(&str, Breaks<'_>)> = vec![
            (
                "a signature over other bytes",
                Box::new(|fake| {
                    let mut other = good.clone();
                    other["notes"] = json!("Other notes.");
                    let bytes = serde_json::to_vec_pretty(&other).unwrap();
                    fake.answer(
                        &signature_path,
                        Answer::new(StatusCode::OK, setup.key.sign(&bytes, "loreforge-release 9.9.9")),
                    );
                }),
            ),
            (
                "a key nobody trusts",
                Box::new(|fake| fake.publish_files(tag, &stranger, &good, "loreforge-release 9.9.9")),
            ),
            ("no manifest", Box::new(|fake| fake.remove(&manifest_path))),
            ("no signature", Box::new(|fake| fake.remove(&signature_path))),
            (
                "the signed manifest of another release",
                Box::new(|fake| {
                    fake.publish_files(tag, &setup.key, &release("9.9.8"), "loreforge-release 9.9.8");
                }),
            ),
            (
                "a signature for another version",
                Box::new(|fake| fake.publish_files(tag, &setup.key, &good, "loreforge-release 9.9.8")),
            ),
        ];
        for (case, break_it) in cases {
            // A good check first: what it offered must go.
            setup.again();
            setup.fake.publish(&setup.key, &good);
            assert_eq!(setup.checked().await["available"]["version"], "9.9.9", "{case}");
            break_it(&setup.fake);
            setup.again();
            assert_error(setup.check().await, StatusCode::BAD_GATEWAY, "update_unverified").await;
            let view = setup.status().await;
            assert_eq!(view["lastCheck"]["outcome"], "unverified", "{case}");
            assert!(view.get("available").is_none(), "{case}: {view}");
        }
    }

    #[tokio::test]
    async fn without_a_release_key_nothing_is_fetched_or_offered() {
        let setup = setup().await;
        setup
            .app
            .state
            .updates
            .use_source(ReleaseSource::serving(&setup.base, TrustRoots::new([], [])).unwrap());
        setup.fake.publish(&setup.key, &release("9.9.9"));
        assert_error(setup.check().await, StatusCode::BAD_GATEWAY, "update_unverified").await;
        assert_eq!(setup.fake.requests(), 1, "only the API was asked");
        let view = setup.status().await;
        assert_eq!(view["install"], json!({"supported": false, "reason": "noKey"}));
    }

    #[tokio::test]
    async fn a_release_this_server_cannot_install_says_why() {
        let setup = setup().await;
        let mut image = release("9.9.9");
        image["imageRequired"] = json!({"base": "Pull the new image.", "rag": "Pull the new image."});
        let mut runtime = release("9.9.9");
        runtime["runtime"] = json!("debian-forky.1");
        let mut launcher = release("9.9.9");
        launcher["requiresLauncher"] = json!(2);
        let mut other_variant = release("9.9.9");
        let ours = if cfg!(feature = "rag") { "rag" } else { "base" };
        other_variant["assets"] = json!(
            other_variant["assets"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|asset| asset["variant"] != ours)
                .cloned()
                .collect::<Vec<_>>()
        );
        for (manifest, blocked, reason) in [
            (image, "image", Some("Pull the new image.")),
            (runtime, "runtime", None),
            (launcher, "launcher", None),
            (other_variant, "platform", None),
        ] {
            setup.again();
            setup.fake.publish(&setup.key, &manifest);
            let view = setup.checked().await;
            let available = &view["available"];
            assert_eq!(available["version"], "9.9.9");
            assert_eq!(available["blockedBy"], blocked, "{available}");
            assert_eq!(available.get("imageReason").and_then(Value::as_str), reason);
            assert_eq!(view["lastCheck"]["outcome"], "available");
        }
    }

    #[tokio::test]
    async fn a_manifest_of_a_newer_format_asks_for_the_image() {
        let setup = setup().await;
        let mut manifest = release("9.9.9");
        manifest["formatVersion"] = json!(2);
        manifest["notes"] = json!(["a shape format 1 doesn't read"]);
        setup.fake.publish(&setup.key, &manifest);
        let view = setup.checked().await;
        let available = &view["available"];
        assert_eq!(available["version"], "9.9.9");
        assert_eq!(available["blockedBy"], "image");
        assert_eq!(available["notes"], "");
        assert!(available.get("publishedAt").is_none());
        assert_eq!(available["releaseUrl"], setup.release_url("v9.9.9"));

        // Authentic, but signed for another version: another release's manifest, published under
        // this tag. Not offered, and not shown as this tag's.
        setup.again();
        let mut other = release("3.0.0");
        other["formatVersion"] = json!(2);
        setup
            .fake
            .publish_files("v9.9.9", &setup.key, &other, "loreforge-release 3.0.0");
        assert_error(setup.check().await, StatusCode::BAD_GATEWAY, "update_unverified").await;
        assert!(setup.status().await.get("available").is_none());
    }

    #[tokio::test]
    async fn an_unreachable_github_is_unavailable_and_forgets_nothing() {
        let setup = setup().await;
        setup.fake.publish(&setup.key, &release("9.9.9"));
        setup.checked().await;
        setup.app.state.updates.use_source(ReleaseSource::unreachable());
        assert_error(
            setup.check().await,
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
        )
        .await;
        let view = setup.status().await;
        assert_eq!(view["lastCheck"]["outcome"], "unavailable");
        assert_eq!(
            view["available"]["version"], "9.9.9",
            "what the last check found stays"
        );

        // GitHub answering with an error is the same.
        setup
            .app
            .state
            .updates
            .use_source(ReleaseSource::serving(&setup.base, setup.key.roots()).unwrap());
        for status in [
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::BAD_GATEWAY,
            StatusCode::FORBIDDEN,
            StatusCode::UNAUTHORIZED,
        ] {
            setup.again();
            setup.fake.answer(LATEST, Answer::new(status, "{}"));
            assert_error(
                setup.check().await,
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
            )
            .await;
        }
        // The release files failing is too.
        setup.again();
        setup.fake.publish(&setup.key, &release("9.9.9"));
        setup.fake.answer(
            &file("v9.9.9", "loreforge-release.json"),
            Answer::new(StatusCode::SERVICE_UNAVAILABLE, ""),
        );
        assert_error(
            setup.check().await,
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
        )
        .await;
    }

    #[tokio::test]
    async fn a_rate_limit_is_passed_on_and_waited_for() {
        let setup = setup().await;
        let reset = clock::now_ms() / 1000 + 120;
        setup.fake.answer(
            LATEST,
            Answer::new(
                StatusCode::FORBIDDEN,
                "{\"message\": \"API rate limit exceeded\"}",
            )
            .with("x-ratelimit-remaining", "0")
            .with("x-ratelimit-reset", &reset.to_string()),
        );
        let response = setup.check().await;
        let wait: u64 = header(&response, "retry-after").unwrap().parse().unwrap();
        assert!((100..=120).contains(&wait), "{wait}");
        assert_error(response, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
        assert_eq!(setup.status().await["lastCheck"]["outcome"], "rateLimited");

        // Until the wait is over nothing is asked, also once the minute is: a check answers the
        // rate limit with the time left, and so does the daily check, quietly.
        setup.again();
        setup.fake.publish(&setup.key, &release("9.9.9"));
        tokio::time::sleep(Duration::from_millis(1100)).await;
        let response = setup.check().await;
        let left: u64 = header(&response, "retry-after").unwrap().parse().unwrap();
        assert!((1..wait).contains(&left), "{left} of {wait}");
        assert_error(response, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
        setup.app.state.updates.daily_tick(clock::now_ms()).await;
        assert_eq!(setup.fake.count(LATEST), 1, "no request while limited");

        // Another answer names its own wait.
        setup
            .app
            .state
            .updates
            .use_source(ReleaseSource::serving(&setup.base, setup.key.roots()).unwrap());
        setup.fake.answer(
            LATEST,
            Answer::new(StatusCode::TOO_MANY_REQUESTS, "").with("retry-after", "30"),
        );
        let response = setup.check().await;
        assert_eq!(header(&response, "retry-after"), Some("30"));
        assert_error(response, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;

        // A wait shorter than the time between two requests names that time instead, and a check
        // meanwhile what is left of it: never a wait after which the answer is the same again.
        setup
            .app
            .state
            .updates
            .use_source(ReleaseSource::serving(&setup.base, setup.key.roots()).unwrap());
        setup
            .app
            .state
            .updates
            .set_min_check_interval(Duration::from_secs(5));
        setup.fake.answer(
            LATEST,
            Answer::new(StatusCode::TOO_MANY_REQUESTS, "").with("retry-after", "1"),
        );
        let asked = setup.fake.count(LATEST);
        let response = setup.check().await;
        assert_eq!(header(&response, "retry-after"), Some("5"));
        assert_error(response, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let response = setup.check().await;
        let left: u64 = header(&response, "retry-after").unwrap().parse().unwrap();
        assert!((2..=4).contains(&left), "{left}");
        assert_error(response, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
        assert_eq!(setup.fake.count(LATEST), asked + 1);
    }

    #[tokio::test]
    async fn redirects_stay_on_the_source() {
        let setup = setup().await;
        setup.fake.publish(&setup.key, &release("9.9.9"));
        let latest = setup.fake.answers.lock().unwrap()[LATEST].clone();

        // Within the source's origin, a redirect is followed (GitHub redirects renamed repositories).
        setup.fake.answer(LATEST, Answer::redirect("/moved/latest"));
        setup.fake.answer("/moved/latest", latest.clone());
        assert_eq!(setup.checked().await["available"]["version"], "9.9.9");

        // To another host (the same server under another name), it isn't.
        let port = setup.base.rsplit(':').next().unwrap();
        setup.again();
        setup.fake.answer("/elsewhere", latest.clone());
        setup.fake.answer(
            LATEST,
            Answer::redirect(&format!("http://localhost:{port}/elsewhere")),
        );
        assert_error(
            setup.check().await,
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
        )
        .await;
        assert_eq!(setup.fake.count("/elsewhere"), 0, "never followed");

        // Nor to https on another host, or with credentials.
        for location in [
            "https://github.com.invalid/x".to_owned(),
            format!("http://user:secret@127.0.0.1:{port}/elsewhere"),
        ] {
            setup.again();
            setup.fake.answer(LATEST, Answer::redirect(&location));
            assert_error(
                setup.check().await,
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
            )
            .await;
        }
        assert_eq!(setup.fake.count("/elsewhere"), 0, "never followed");

        // Five redirects are followed, a sixth isn't.
        for (hops, works) in [(5, true), (6, false)] {
            setup.again();
            setup.fake.answer(LATEST, Answer::redirect("/hop1"));
            for hop in 1..hops {
                setup.fake.answer(
                    &format!("/hop{hop}"),
                    Answer::redirect(&format!("/hop{}", hop + 1)),
                );
            }
            setup.fake.answer(&format!("/hop{hops}"), latest.clone());
            let response = setup.check().await;
            if works {
                assert_eq!(response.status(), StatusCode::OK, "{hops} hops");
            } else {
                assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
                assert_eq!(setup.fake.count("/hop5"), 2, "the fifth redirect was followed");
                assert_eq!(setup.fake.count("/hop6"), 0, "the sixth wasn't");
            }
        }
    }

    #[tokio::test]
    async fn oversize_answers_are_refused() {
        let setup = setup().await;
        let tag = "v9.9.9";

        // A long release text and many files make a large answer, which is read all the same:
        // only its tag counts.
        setup.again();
        setup.fake.publish(&setup.key, &release("9.9.9"));
        let uploader = json!({"login": "someone", "id": 1, "avatar_url": "x".repeat(1200)});
        let assets: Vec<Value> = (0..40)
            .map(|n| json!({"name": format!("file-{n}"), "uploader": uploader}))
            .collect();
        let long = json!({"tag_name": tag, "draft": false, "prerelease": false,
                          "body": "é".repeat(120_000), "assets": assets});
        assert!(serde_json::to_vec(&long).unwrap().len() > 256 * 1024);
        setup.fake.answer(LATEST, Answer::json(&long).chunked());
        assert_eq!(setup.checked().await["available"]["version"], "9.9.9");

        // The API's answer: refused by its length, and while it streams without one.
        for chunked in [false, true] {
            setup.again();
            let mut huge = json!({"tag_name": tag, "body": "x".repeat(1100 * 1024)});
            huge["draft"] = json!(false);
            let answer = Answer::json(&huge);
            setup
                .fake
                .answer(LATEST, if chunked { answer.chunked() } else { answer });
            assert_error(
                setup.check().await,
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
            )
            .await;
        }

        // A manifest over 64 KiB, and a signature over 4 KiB, each both ways: never offered.
        let mut padded = release("9.9.9");
        padded["padding"] = json!("x".repeat(70 * 1024));
        for chunked in [false, true] {
            setup.again();
            setup.fake.publish(&setup.key, &padded);
            let manifest = setup.fake.answers.lock().unwrap()[&file(tag, "loreforge-release.json")].clone();
            if chunked {
                setup
                    .fake
                    .answer(&file(tag, "loreforge-release.json"), manifest.chunked());
            }
            assert_error(setup.check().await, StatusCode::BAD_GATEWAY, "update_unverified").await;
        }
        for chunked in [false, true] {
            setup.again();
            setup.fake.publish(&setup.key, &release("9.9.9"));
            let mut signature = setup.fake.answers.lock().unwrap()[&file(tag, SIGNATURE_FILE)].clone();
            let text = String::from_utf8(signature.body).unwrap();
            signature.body = text
                .replacen(
                    "untrusted comment: ",
                    &format!("untrusted comment: {}", "x".repeat(5000)),
                    1,
                )
                .into_bytes();
            signature.chunked = chunked;
            setup.fake.answer(&file(tag, SIGNATURE_FILE), signature);
            assert_error(setup.check().await, StatusCode::BAD_GATEWAY, "update_unverified").await;
        }
        assert!(setup.status().await.get("available").is_none());

        // The caps hold while the files are read, not only when the manifest is checked: with
        // smaller ones, an ordinary manifest and signature are refused, both ways.
        let manifest_bytes = serde_json::to_vec_pretty(&release("9.9.9")).unwrap().len();
        let signature_bytes = setup.key.sign(b"x", "loreforge-release 9.9.9").len();
        assert!(manifest_bytes > 1024 && signature_bytes > 128);
        for caps in [
            Caps {
                manifest: 1024,
                ..Caps::DEFAULT
            },
            Caps {
                signature: 128,
                ..Caps::DEFAULT
            },
        ] {
            for chunked in [false, true] {
                setup.app.state.updates.use_source(
                    ReleaseSource::serving(&setup.base, setup.key.roots())
                        .unwrap()
                        .with_caps(caps),
                );
                setup.fake.publish(&setup.key, &release("9.9.9"));
                if chunked {
                    for name in ["loreforge-release.json", SIGNATURE_FILE] {
                        let answer = setup.fake.answers.lock().unwrap()[&file(tag, name)].clone();
                        setup.fake.answer(&file(tag, name), answer.chunked());
                    }
                }
                assert_error(setup.check().await, StatusCode::BAD_GATEWAY, "update_unverified").await;
            }
        }
        // With the usual caps it verifies.
        setup
            .app
            .state
            .updates
            .use_source(ReleaseSource::serving(&setup.base, setup.key.roots()).unwrap());
        assert_eq!(setup.checked().await["available"]["version"], "9.9.9");
    }

    #[tokio::test]
    async fn with_checks_off_nothing_ever_connects() {
        let setup = setup_with(&[("UPDATE_CHECK", "off")]).await;
        setup.fake.publish(&setup.key, &release("9.9.9"));
        assert_error(setup.check().await, StatusCode::CONFLICT, "update_checks_off").await;
        setup.again();
        assert_error(setup.check().await, StatusCode::CONFLICT, "update_checks_off").await;
        let view = setup.status().await;
        assert_eq!(view["checks"], "off");
        assert!(view.get("lastCheck").is_none());
        let now = clock::now_ms();
        for at in [now, now + DAY_MS, now + 30 * DAY_MS] {
            setup.app.state.updates.daily_tick(at).await;
        }
        assert_eq!(setup.fake.requests(), 0);
        assert!(!setup.layout().updates().exists(), "nothing was written either");
    }

    #[tokio::test]
    async fn reading_the_status_never_connects() {
        let setup = setup().await;
        setup.fake.publish(&setup.key, &release("9.9.9"));
        for _ in 0..3 {
            let view = setup.status().await;
            assert_eq!(view["checks"], "manual");
            assert!(view.get("lastCheck").is_none());
        }
        // Nor does the settings screen.
        let response = setup.app.get_as("/api/v1/admin/instance", &setup.dm.cookie).await;
        assert_eq!(body_json(response).await["updateCheck"], "manual");
        assert_eq!(setup.fake.requests(), 0);
        assert!(!setup.layout().updates().exists(), "nothing was written either");
    }

    #[tokio::test]
    async fn checks_that_come_together_share_one_request_and_one_a_minute_is_enough() {
        let setup = setup().await;
        // No minute to wait: only sharing the request under way can make the eight checks one.
        setup.again();
        setup.fake.publish(&setup.key, &release("9.9.9"));
        *setup.fake.delay.lock().unwrap() = Duration::from_millis(300);
        let checks = (0..8).map(|_| setup.check());
        let responses = futures_util::future::join_all(checks).await;
        for response in responses {
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(body_json(response).await["available"]["version"], "9.9.9");
        }
        assert_eq!(setup.fake.count(LATEST), 1);
        assert_eq!(setup.fake.requests(), 3);

        // Within the minute, a check answers what the last one found.
        let minute = || {
            setup
                .app
                .state
                .updates
                .set_min_check_interval(loreforge_server::update::MIN_CHECK_INTERVAL);
        };
        minute();
        *setup.fake.delay.lock().unwrap() = Duration::ZERO;
        setup.fake.latest(&current_tag());
        assert_eq!(setup.checked().await["available"]["version"], "9.9.9");
        assert_eq!(setup.fake.count(LATEST), 1);
        // Also when it failed.
        setup.again();
        setup
            .fake
            .answer(LATEST, Answer::new(StatusCode::INTERNAL_SERVER_ERROR, "{}"));
        assert_error(
            setup.check().await,
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
        )
        .await;
        assert_eq!(setup.fake.count(LATEST), 2);
        minute();
        setup.fake.latest(&current_tag());
        assert_error(
            setup.check().await,
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
        )
        .await;
        assert_eq!(setup.fake.count(LATEST), 2, "no second request");

        // Once the minute is over, GitHub is asked again.
        setup.again();
        let view = setup.checked().await;
        assert_eq!(view["lastCheck"]["outcome"], "upToDate");
        assert_eq!(setup.fake.count(LATEST), 3);
    }

    #[tokio::test]
    async fn the_daily_check_runs_when_due_and_keeps_the_next_time() {
        let setup = setup_with(&[("UPDATE_CHECK", "daily")]).await;
        setup.fake.publish(&setup.key, &release("9.9.9"));
        let updates = &setup.app.state.updates;
        let now = clock::now_ms();
        // Turned on, it waits some minutes after the start, and keeps that time.
        updates.daily_tick(now).await;
        assert_eq!(setup.fake.requests(), 0);
        let due = status::read(&setup.layout()).next_check_at.unwrap();
        assert!(
            (now + 10 * 60_000..now + 70 * 60_000).contains(&due),
            "{}",
            due - now
        );
        updates.daily_tick(due - 1).await;
        assert_eq!(setup.fake.requests(), 0);

        // Due: it checks, and the next one is a day and up to an hour after that check.
        let before = clock::now_ms();
        updates.daily_tick(due).await;
        let after = clock::now_ms();
        assert_eq!(setup.fake.count(LATEST), 1);
        assert_eq!(setup.status().await["available"]["version"], "9.9.9");
        let next = status::read(&setup.layout()).next_check_at.unwrap();
        assert!(
            (before + DAY_MS..after + DAY_MS + HOUR_MS).contains(&next),
            "{}",
            next - before
        );
        updates.daily_tick(due + HOUR_MS).await;
        assert_eq!(setup.fake.count(LATEST), 1);

        // A restart keeps the time: no check at once.
        let restarted = Updates::new(&setup.app.state.config);
        restarted.use_source(ReleaseSource::serving(&setup.base, setup.key.roots()).unwrap());
        restarted.daily_tick(due + 2 * HOUR_MS).await;
        assert_eq!(setup.fake.count(LATEST), 1);
        restarted.daily_tick(next).await;
        assert_eq!(setup.fake.count(LATEST), 2);

        // A DM's check counts as the day's too.
        restarted.set_min_check_interval(Duration::ZERO);
        let before = status::read(&setup.layout()).next_check_at.unwrap();
        setup.again();
        setup.checked().await;
        let after = status::read(&setup.layout()).next_check_at.unwrap();
        assert!(
            after >= clock::now_ms() + DAY_MS - 1000 && after != before,
            "{after}"
        );
    }

    #[tokio::test]
    async fn only_the_daily_setting_checks_by_itself() {
        let setup = setup().await;
        setup.fake.publish(&setup.key, &release("9.9.9"));
        let now = clock::now_ms();
        for at in [now, now + DAY_MS, now + 30 * DAY_MS] {
            setup.app.state.updates.daily_tick(at).await;
        }
        assert_eq!(setup.fake.requests(), 0);
        assert!(!setup.layout().updates().exists());
    }

    #[tokio::test]
    async fn what_a_check_found_survives_a_restart() {
        let setup = setup().await;
        setup.fake.publish(&setup.key, &release("9.9.9"));
        let checked = setup.checked().await;
        // The check made `updates/` the way an install would, state first.
        assert!(setup.layout().launch_file().is_file());
        let stored: Value =
            serde_json::from_slice(&std::fs::read(setup.layout().status_file()).unwrap()).unwrap();
        assert_eq!(stored["lastCheck"]["outcome"], "available");
        assert_eq!(stored["available"]["version"], "9.9.9");
        assert_eq!(stored["available"]["notes"], NOTES);
        assert_eq!(stored["latest"]["etag"], "W/\"v9.9.9\"");

        let restarted = Updates::new(&setup.app.state.config);
        restarted.use_source(ReleaseSource::serving(&setup.base, setup.key.roots()).unwrap());
        let view = serde_json::to_value(restarted.status_view().await.unwrap()).unwrap();
        assert_eq!(
            steady(view["available"].clone()),
            steady(checked["available"].clone())
        );
        assert_eq!(view["lastCheck"], checked["lastCheck"]);
        assert_eq!(setup.fake.requests(), 3, "no request after the restart");
    }

    #[tokio::test]
    async fn a_release_no_newer_than_the_running_version_is_no_longer_offered() {
        let setup = setup().await;
        // As an update to that version, or a newer image, leaves it.
        setup
            .app
            .state
            .updates
            .change_status(|status| {
                status.available = Some(Available::Release(release(version::current())));
            })
            .unwrap();
        assert!(setup.status().await.get("available").is_none());
        setup
            .app
            .state
            .updates
            .change_status(|status| {
                status.available = Some(Available::Release(release("9.9.9")));
            })
            .unwrap();
        assert_eq!(setup.status().await["available"]["version"], "9.9.9");
        // What can't be read as a release isn't shown.
        setup
            .app
            .state
            .updates
            .change_status(|status| status.available = Some(Available::Release(json!({"version": "9.9.9"}))))
            .unwrap();
        assert!(setup.status().await.get("available").is_none());
    }

    #[tokio::test]
    async fn the_status_has_its_documented_shape() {
        let setup = setup().await;
        let view = setup.status().await;
        let keys = |value: &Value| {
            let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
            keys.sort();
            keys
        };
        assert_eq!(keys(&view), ["checks", "currentVersion", "install", "variant"]);
        assert_eq!(view["currentVersion"], version::current());
        assert_eq!(
            view["variant"],
            if cfg!(feature = "rag") { "rag" } else { "base" }
        );
        assert_eq!(view["checks"], "manual");

        setup.fake.publish(&setup.key, &release("9.9.9"));
        setup.checked().await;
        status::record(
            &setup.layout(),
            LastResult {
                kind: ResultKind::RolledBack,
                from: Some("0.1.0".to_owned()),
                to: "0.2.0".to_owned(),
                at: 1_764_400_000_000,
                reason: Some("did_not_start".to_owned()),
            },
        )
        .unwrap();
        let view = setup.status().await;
        assert_eq!(
            keys(&view),
            [
                "available",
                "checks",
                "currentVersion",
                "install",
                "lastCheck",
                "lastResult",
                "variant"
            ]
        );
        let install = &view["install"];
        match install.get("reason") {
            None => assert_eq!(install, &json!({"supported": true})),
            // A data directory mounted noexec can't run an update.
            Some(reason) => assert_eq!(install, &json!({"supported": false, "reason": reason})),
        }
        let mut available = keys(&view["available"]);
        available.retain(|key| key != "freeBytes");
        assert_eq!(
            available,
            [
                "notes",
                "publishedAt",
                "releaseUrl",
                "requiredFreeBytes",
                "version"
            ]
        );
        assert_eq!(keys(&view["lastCheck"]), ["at", "outcome"]);
        assert_eq!(
            view["lastResult"],
            json!({"kind": "rolledBack", "from": "0.1.0", "to": "0.2.0", "at": 1_764_400_000_000_i64,
                   "reason": "did_not_start"})
        );
        // The same view in the OpenAPI document.
        let document = serde_json::to_value(loreforge_server::openapi::document()).unwrap();
        let schema = &document["components"]["schemas"]["UpdateStatusView"];
        let mut required: Vec<&str> = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|key| key.as_str().unwrap())
            .collect();
        required.sort_unstable();
        assert_eq!(required, ["checks", "currentVersion", "install", "variant"]);
    }

    // ---- Installs (ADR-141), against the same fake GitHub -------------------------------------

    use std::io::Write as _;

    use loreforge_server::update::apply::{JobLimits, Restart};
    use loreforge_server::update::command_lock;
    use loreforge_server::update::launch_state::{
        self, LaunchState, RollbackReason, RolledBack, Stored, Trial,
    };
    use loreforge_server::update::layout::{ReleaseVersion, Snapshot, check_snapshot};
    use loreforge_server::update::space::Disk;
    use sha2::{Digest, Sha256};
    use tokio_util::sync::CancellationToken;

    /// How long a test waits for a job.
    const JOB_PATIENCE: Duration = Duration::from_secs(60);

    /// A release that passes its test (`elapsedMs` 1000: a deadline of 303 s) and can't serve.
    const SCRIPT: &str = "#!/bin/sh\nif [ \"$1\" = preflight ]; then\n  echo '{\"ok\":true,\"version\":\"9.9.9\",\"migrations\":1,\"unreadable\":0,\"elapsedMs\":1000}'\n  exit 0\nfi\nexit 1\n";

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    /// A script release whose test prints `line` and exits with `code`.
    fn script(line: &str, code: u8) -> Vec<u8> {
        format!("#!/bin/sh\nif [ \"$1\" = preflight ]; then\n  echo '{line}'\n  exit {code}\nfi\nexit 1\n")
            .into_bytes()
    }

    /// What the release's signed manifest says of this platform's binary, and the file served.
    struct Signed {
        gz: Vec<u8>,
        sha256: String,
        binary_size: u64,
        binary_sha256: String,
    }

    impl Signed {
        /// `binary`, gzipped, as the release tooling signs it.
        fn of(binary: &[u8]) -> Self {
            let gz = gzip(binary);
            Self {
                sha256: sha256_hex(&gz),
                gz,
                binary_size: binary.len() as u64,
                binary_sha256: sha256_hex(binary),
            }
        }
    }

    /// Installs can run here: a release platform whose data directory may hold programs. On CI, a
    /// release platform must be able to: a skip there would hide every install test.
    fn installable_here(setup: &Setup) -> bool {
        let platform = cfg!(unix) && version::TARGET.is_some();
        if !platform || setup.app.state.updates.disk().noexec {
            assert!(
                !(platform && std::env::var_os("CI").is_some()),
                "the test data directory is mounted noexec on CI"
            );
            eprintln!("skipped: this platform can't install updates");
            return false;
        }
        true
    }

    impl Fake {
        /// Publishes `version` as the latest release, with `signed` as this platform's binary.
        fn publish_release(&self, key: &Key, version: &str, signed: &Signed) -> Value {
            let mut manifest = release(version);
            let tag = format!("v{version}");
            let mut served = None;
            for asset in manifest["assets"].as_array_mut().unwrap() {
                if asset["target"] == version::TARGET.unwrap() && asset["variant"] == version::VARIANT {
                    asset["size"] = json!(signed.gz.len());
                    asset["sha256"] = json!(signed.sha256);
                    asset["binarySize"] = json!(signed.binary_size);
                    asset["binarySha256"] = json!(signed.binary_sha256);
                    served = Some(asset["file"].as_str().unwrap().to_owned());
                }
            }
            self.publish(key, &manifest);
            self.answer(
                &file(&tag, &served.unwrap()),
                Answer::new(StatusCode::OK, signed.gz.clone()),
            );
            manifest
        }

        /// Serves every file of the release tagged `tag` the way GitHub does: through a redirect
        /// to its file host (here another path on the same server).
        fn redirect_files(&self, tag: &str) {
            let prefix = file(tag, "");
            let mut answers = self.answers.lock().unwrap();
            let files: Vec<String> = answers
                .keys()
                .filter(|path| path.starts_with(&prefix))
                .cloned()
                .collect();
            for path in files {
                let hosted = format!("/release-assets{path}");
                let answer = answers.insert(path, Answer::redirect(&hosted)).unwrap();
                answers.insert(hosted, answer);
            }
        }
    }

    impl Setup {
        async fn install(&self, version: &str) -> Response<Body> {
            self.app
                .call(
                    Method::POST,
                    "/api/v1/admin/updates/install",
                    Some(&self.dm.cookie),
                    Some(json!({ "version": version })),
                )
                .await
        }

        /// An install that must start: the status it answers.
        async fn installing(&self, version: &str) -> Value {
            let response = self.install(version).await;
            assert_eq!(response.status(), StatusCode::ACCEPTED);
            body_json(response).await
        }

        /// Waits for the job to stop running, and returns the status then.
        async fn settled(&self) -> Value {
            let deadline = std::time::Instant::now() + JOB_PATIENCE;
            loop {
                let view = self.status().await;
                if view.get("job").is_none() {
                    return view;
                }
                assert!(std::time::Instant::now() < deadline, "the job still runs: {view}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        /// Waits for the job to reach `step`.
        async fn at_step(&self, step: &str) -> Value {
            let deadline = std::time::Instant::now() + JOB_PATIENCE;
            loop {
                let view = self.status().await;
                if view["job"]["step"] == step {
                    return view;
                }
                assert!(
                    view.get("job").is_some() && std::time::Instant::now() < deadline,
                    "the job never reached {step}: {view}"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        /// Waits for the job to ask the server to restart.
        async fn restart_requested(&self) {
            tokio::time::timeout(JOB_PATIENCE, self.app.state.updates.restart_requested())
                .await
                .unwrap_or_else(|_| panic!("no restart was asked for"));
        }

        /// The job failed with `reason`, and left nothing behind but the state and the status.
        async fn failed_with(&self, reason: &str) {
            let view = self.settled().await;
            let result = &view["lastResult"];
            assert_eq!(
                (
                    result["kind"].as_str(),
                    result["reason"].as_str(),
                    result["to"].as_str()
                ),
                (Some("failed"), Some(reason), Some("9.9.9")),
                "{view}"
            );
            // The image's binary knows its own version, though a trial's `from` names none.
            assert_eq!(result["from"], version::current(), "{view}");
            assert_eq!(self.leftovers(), Vec::<String>::new());
            assert!(self.stored_status().pending.is_none());
            assert_eq!(self.launch_state(), LaunchState::default());
            // The permit is back: a backup can be made, and the server serves on.
            let backup = self.app.get_as("/api/v1/admin/backup", &self.dm.cookie).await;
            assert_eq!(backup.status(), StatusCode::OK);
        }

        /// What is in `updates/` besides `launch.json` and `status.json`.
        fn leftovers(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(self.layout().updates())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name != "launch.json" && name != "status.json")
                .collect();
            names.sort();
            names
        }

        /// What `status.json` holds, read as the server reads it: never while the job replaces it.
        fn stored_status(&self) -> status::Status {
            self.app.state.updates.stored_status()
        }

        fn launch_state(&self) -> LaunchState {
            match launch_state::read(&self.layout()).unwrap() {
                Stored::V1(state) => state,
                other => panic!("{other:?}"),
            }
        }

        fn backups(&self) -> Vec<String> {
            let dir = self.app.state.config.data_dir.join("backups");
            let mut names: Vec<String> = std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            names
        }

        /// Takes the ready install, snapshots and commits it, as `serve` does once it stopped.
        async fn commit(&self) -> Restart {
            let prepared = self.app.state.updates.take_prepared().unwrap();
            match prepared.snapshot(&self.app.db, &CancellationToken::new()).await {
                Ok(snapshotted) => snapshotted.commit(&self.app.db).await,
                Err(restart) => restart,
            }
        }

        /// A universe made through the API, as a DM's edit: its status.
        async fn edit(&self, name: &str) -> StatusCode {
            self.app
                .post(
                    "/api/v1/universes",
                    Some(&self.dm.cookie),
                    json!({ "name": name }),
                )
                .await
                .status()
        }
    }

    /// The universes' names in the database file at `path`.
    async fn universes_in(path: &std::path::Path) -> Vec<String> {
        use sqlx::ConnectOptions;
        let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(path)
            .read_only(true)
            .connect()
            .await
            .unwrap();
        let names = sqlx::query_scalar("SELECT name FROM universes ORDER BY name")
            .fetch_all(&mut conn)
            .await
            .unwrap();
        sqlx::Connection::close(conn).await.unwrap();
        names
    }

    fn v(text: &str) -> ReleaseVersion {
        ReleaseVersion::parse(text).unwrap()
    }

    #[tokio::test]
    async fn an_install_runs_up_to_its_commit_and_restarts_into_the_trial() {
        let started = std::time::Instant::now();
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        let binary = SCRIPT.as_bytes();
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(binary));
        // As on GitHub, the release files come through a redirect to another host.
        setup.fake.redirect_files("v9.9.9");
        // Older pre-update backups: with the new one, only the newest two stay.
        let backups = setup.app.state.config.data_dir.join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        for stamp in ["20260101-000000", "20260201-000000", "20260301-000000"] {
            std::fs::write(
                backups.join(format!("loreforge-pre-update-0.0.9-{stamp}.tar")),
                b"old",
            )
            .unwrap();
        }
        assert_eq!(setup.edit("Before the install").await, StatusCode::CREATED);

        let accepted = setup.installing("9.9.9").await;
        let job = &accepted["job"];
        assert_eq!(job["version"], "9.9.9", "{accepted}");
        assert!(job["startedAt"].is_i64(), "{accepted}");
        let pending = setup.stored_status().pending.unwrap();
        assert_eq!(
            (pending.version.as_str(), pending.from.as_deref()),
            ("9.9.9", Some(version::current()))
        );

        setup.restart_requested().await;
        let view = setup.status().await;
        assert_eq!(view["job"]["step"], "restart", "{view}");
        // The install holds the permit until the restart: no backup meanwhile.
        assert_error(
            setup.app.get_as("/api/v1/admin/backup", &setup.dm.cookie).await,
            StatusCode::CONFLICT,
            "update_in_progress",
        )
        .await;
        // Still serving until the restart: an edit now is in the snapshot.
        assert_eq!(setup.edit("During the install").await, StatusCode::CREATED);
        let prepared = setup.app.state.updates.take_prepared().unwrap();
        assert_eq!(prepared.version(), &v("9.9.9"));
        assert_eq!(prepared.deadline_secs(), 303);
        let staging = prepared.staging().to_owned();
        let staged = staging.file_name().unwrap().to_str().unwrap().to_owned();
        assert!(staged.starts_with(".staging-9.9.9-"), "{staged}");
        // Only the server's user enters it: it gets a copy of the database (the snapshot), and
        // becomes the release's directory.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&staging).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{mode:o}");
        }
        // Commands are kept away from the database from now on.
        assert!(matches!(
            command_lock::try_exclusive(&setup.app.state.config.data_dir),
            Err(command_lock::CommandLockError::Held)
        ));

        let snapshotted = prepared
            .snapshot(&setup.app.db, &CancellationToken::new())
            .await
            .unwrap();
        // Nothing is committed by the snapshot: the trial is written last.
        assert_eq!(setup.launch_state(), LaunchState::default());
        let restart = snapshotted.commit(&setup.app.db).await;
        assert_eq!(restart.committed(), Some(&v("9.9.9")));
        // Commands stay away until the exec lets `.cli.lock` go.
        assert!(matches!(
            command_lock::try_exclusive(&setup.app.state.config.data_dir),
            Err(command_lock::CommandLockError::Held)
        ));

        // The release is in place, verified, with a whole snapshot of the database.
        let layout = setup.layout();
        assert!(!staging.exists());
        assert_eq!(std::fs::read(layout.binary(&v("9.9.9"))).unwrap(), binary);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(layout.binary(&v("9.9.9")))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        let host = loreforge_server::update::manifest::Host::this();
        loreforge_server::update::layout::verify_installed(&layout, &v("9.9.9"), &setup.key.roots(), &host)
            .unwrap();
        assert_eq!(
            check_snapshot(&layout.snapshot(&v("9.9.9"))).unwrap(),
            Snapshot::Sound
        );
        assert_eq!(
            universes_in(&layout.snapshot(&v("9.9.9"))).await,
            ["Before the install", "During the install"]
        );
        assert_eq!(setup.leftovers(), ["9.9.9"]);
        // The commit point: the trial, from the image's binary, with the deadline its test gave.
        let trial = setup.launch_state();
        assert_eq!(trial.active, None);
        assert_eq!(trial.rolled_back, None);
        let pending_trial = trial.trial.unwrap();
        assert_eq!(
            (
                pending_trial.version.clone(),
                pending_trial.from.clone(),
                pending_trial.attempts,
                pending_trial.deadline_secs
            ),
            (v("9.9.9"), None, 0, 303)
        );
        assert!(pending_trial.started_at > 0);
        // The trial settles the job when it confirms.
        assert_eq!(setup.stored_status().pending.unwrap().version, "9.9.9");
        assert!(setup.stored_status().last_result.is_none());
        // A pre-update backup was made, and only two are kept.
        let kept = setup.backups();
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert_eq!(kept[0], "loreforge-pre-update-0.0.9-20260301-000000.tar");
        assert!(
            kept[1].starts_with(&format!("loreforge-pre-update-{}-", version::current())),
            "{kept:?}"
        );
        // The database is closed: nothing can write after the snapshot.
        assert!(setup.app.db.writer.is_closed() && setup.app.db.reader.is_closed());
        // The fake saw the API, then the manifest, its signature and the download, each once and
        // each through its redirect.
        assert_eq!(setup.fake.requests(), 7);
        assert_eq!(setup.fake.count(LATEST), 1);
        for name in ["loreforge-release.json", SIGNATURE_FILE] {
            assert_eq!(
                setup
                    .fake
                    .count(&format!("/release-assets{}", file("v9.9.9", name))),
                1
            );
        }
        drop(restart);
        drop(command_lock::try_exclusive(&setup.app.state.config.data_dir).unwrap());
        eprintln!("install up to the commit: {:?}", started.elapsed());
    }

    #[tokio::test]
    async fn an_edit_after_the_snapshot_fails_rather_than_being_lost() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        setup.installing("9.9.9").await;
        setup.restart_requested().await;
        let prepared = setup.app.state.updates.take_prepared().unwrap();
        let snapshotted = prepared
            .snapshot(&setup.app.db, &CancellationToken::new())
            .await
            .unwrap();
        // The writer is held from the snapshot on: the edit can't land, so no rollback can lose it.
        let refused = setup.edit("After the snapshot").await;
        assert!(refused.is_server_error(), "{refused}");
        let restart = snapshotted.commit(&setup.app.db).await;
        assert!(restart.committed().is_some());
        let layout = setup.layout();
        assert_eq!(
            universes_in(&layout.snapshot(&v("9.9.9"))).await,
            Vec::<String>::new()
        );
        assert_eq!(universes_in(&layout.database()).await, Vec::<String>::new());
        // And after the commit nothing reaches the database at all.
        assert!(!setup.edit("After the commit").await.is_success());
    }

    #[tokio::test]
    async fn a_failed_commit_removes_the_snapshot_and_restarts_without_the_update() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        setup.installing("9.9.9").await;
        setup.restart_requested().await;
        let prepared = setup.app.state.updates.take_prepared().unwrap();
        let snapshotted = prepared
            .snapshot(&setup.app.db, &CancellationToken::new())
            .await
            .unwrap();
        // launch.json changed under the install: it doesn't commit over it.
        let changed = LaunchState {
            active: Some(v("0.0.1")),
            ..LaunchState::default()
        };
        launch_state::write(&setup.layout(), &changed).unwrap();
        let restart = snapshotted.commit(&setup.app.db).await;
        assert_eq!(restart.committed(), None);
        assert_eq!(setup.leftovers(), Vec::<String>::new());
        assert_eq!(setup.launch_state(), changed);
        let stored = setup.stored_status();
        assert!(stored.pending.is_none());
        let result = stored.last_result.unwrap();
        assert_eq!(
            (result.kind, result.reason.as_deref()),
            (ResultKind::Failed, Some("snapshot_failed"))
        );
        assert!(
            setup.app.db.writer.is_closed(),
            "the server restarts all the same"
        );
    }

    #[tokio::test]
    async fn a_download_that_is_not_what_the_release_signed_is_not_installed() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        let binary = SCRIPT.as_bytes();
        let mut wrong_hash = Signed::of(binary);
        wrong_hash.sha256 = "ab".repeat(32);
        let mut larger = Signed::of(binary);
        larger.binary_size -= 1;
        let bomb = Signed {
            binary_size: 1024,
            binary_sha256: sha256_hex(&[0; 1024]),
            ..Signed::of(&vec![0; 64 * 1024 * 1024])
        };
        let mut not_gzip = Signed::of(binary);
        not_gzip.gz = binary.to_vec();
        not_gzip.sha256 = sha256_hex(binary);
        for (case, signed) in [
            ("a .gz with another hash", wrong_hash),
            ("a binary larger than signed", larger),
            ("a gzip bomb", bomb),
            ("not gzip", not_gzip),
        ] {
            setup.again();
            setup.fake.publish_release(&setup.key, "9.9.9", &signed);
            let started = std::time::Instant::now();
            setup.installing("9.9.9").await;
            setup.failed_with("unverified").await;
            assert!(started.elapsed() < Duration::from_secs(30), "{case}");
        }
        // A download larger than signed is cut off where it passes the size.
        let mut short = Signed::of(binary);
        short.gz.extend_from_slice(&[0; 4096]);
        let manifest = setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(binary));
        let file_name = manifest["assets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|asset| asset["target"] == version::TARGET.unwrap() && asset["variant"] == version::VARIANT)
            .unwrap()["file"]
            .as_str()
            .unwrap()
            .to_owned();
        setup.fake.answer(
            &file("v9.9.9", &file_name),
            Answer::new(StatusCode::OK, short.gz).chunked(),
        );
        setup.installing("9.9.9").await;
        setup.failed_with("unverified").await;
        // A release whose file is missing can't be fetched.
        setup.fake.remove(&file("v9.9.9", &file_name));
        setup.installing("9.9.9").await;
        setup.failed_with("unavailable").await;
        // What an earlier install of the version left in its place goes before the download, not
        // only at the commit once the server has stopped: one that can't go fails the install
        // while the server serves.
        let leftover = setup.layout().version_dir(&v("9.9.9"));
        std::fs::create_dir(&leftover).unwrap();
        std::fs::write(leftover.join("loreforge"), b"left by an earlier install").unwrap();
        setup.installing("9.9.9").await;
        setup.failed_with("unavailable").await;
        assert!(!leftover.exists());
    }

    #[tokio::test]
    async fn an_install_needs_the_space_it_names() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        setup.app.state.updates.set_disk(Some(Disk {
            free_bytes: Some(HEADROOM),
            noexec: false,
        }));
        assert_error(
            setup.install("9.9.9").await,
            StatusCode::INSUFFICIENT_STORAGE,
            "update_no_space",
        )
        .await;
        // Nothing started: no job, nothing pending, and the next try isn't refused as running.
        let view = setup.status().await;
        assert!(
            view.get("job").is_none() && view.get("lastResult").is_none(),
            "{view}"
        );
        assert_eq!(setup.leftovers(), Vec::<String>::new());
        setup.app.state.updates.set_disk(None);
        setup.again();
        setup.installing("9.9.9").await;
        setup.restart_requested().await;
    }

    #[tokio::test]
    async fn a_release_that_fails_its_test_is_not_installed() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        // The running version reads every row of the live database: no row may be unreadable.
        assert_eq!(setup.edit("Aldmere").await, StatusCode::CREATED);
        for (case, binary) in [
            (
                "exits 1",
                script(
                    r#"{"ok":true,"version":"9.9.9","migrations":0,"unreadable":0,"elapsedMs":1}"#,
                    1,
                ),
            ),
            (
                "says not ok",
                script(
                    r#"{"ok":false,"version":"9.9.9","migrations":null,"unreadable":null,"elapsedMs":null,"error":"the migration failed"}"#,
                    0,
                ),
            ),
            (
                "reads less",
                script(
                    r#"{"ok":true,"version":"9.9.9","migrations":0,"unreadable":1,"elapsedMs":1}"#,
                    0,
                ),
            ),
            (
                "is another version",
                script(
                    r#"{"ok":true,"version":"9.9.8","migrations":0,"unreadable":0,"elapsedMs":1}"#,
                    0,
                ),
            ),
            ("prints nothing", b"#!/bin/sh\nexit 0\n".to_vec()),
        ] {
            setup.again();
            setup
                .fake
                .publish_release(&setup.key, "9.9.9", &Signed::of(&binary));
            setup.installing("9.9.9").await;
            setup.failed_with("preflight").await;
            eprintln!("{case}: refused");
        }
        // A migration that would take longer than a trial may.
        setup.again();
        let slow = script(
            r#"{"ok":true,"version":"9.9.9","migrations":5,"unreadable":0,"elapsedMs":2400001}"#,
            0,
        );
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(&slow));
        setup.installing("9.9.9").await;
        setup.failed_with("migration_too_long").await;
    }

    #[tokio::test]
    async fn a_live_database_this_version_cannot_scan_is_not_the_release_s_failure() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        // This version's own scan, which the release's test is judged by, can't list universes.
        sqlx::query("ALTER TABLE universes RENAME TO universes_elsewhere")
            .execute(&setup.app.db.writer)
            .await
            .unwrap();
        setup.installing("9.9.9").await;
        let view = setup.settled().await;
        let result = &view["lastResult"];
        assert_eq!(
            (result["kind"].as_str(), result["reason"].as_str()),
            (Some("failed"), Some("baseline")),
            "{view}"
        );
        assert_eq!(setup.leftovers(), Vec::<String>::new());
        assert!(setup.stored_status().pending.is_none());
    }

    #[tokio::test]
    async fn a_test_that_hangs_is_stopped_and_nothing_else_runs_meanwhile() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        setup.app.state.updates.set_job_limits(JobLimits {
            preflight: Duration::from_secs(10),
            ..JobLimits::DEFAULT
        });
        let hangs = b"#!/bin/sh\nexec sleep 60\n".to_vec();
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(&hangs));
        setup.installing("9.9.9").await;
        let view = setup.at_step("test").await;
        assert_eq!(view["job"]["version"], "9.9.9");
        // One install at a time, and no backup or export while it runs.
        setup.again();
        assert_error(
            setup.install("9.9.9").await,
            StatusCode::CONFLICT,
            "update_in_progress",
        )
        .await;
        for path in ["/api/v1/admin/backup", "/api/v1/admin/export"] {
            assert_error(
                setup.app.get_as(path, &setup.dm.cookie).await,
                StatusCode::CONFLICT,
                "update_in_progress",
            )
            .await;
        }
        // The step is shown before the copy of the database it tests is made.
        let deadline = std::time::Instant::now() + JOB_PATIENCE;
        let scratch = loop {
            let scratch: Vec<String> = setup
                .leftovers()
                .into_iter()
                .filter(|name| name.starts_with(".preflight-"))
                .collect();
            if !scratch.is_empty() || std::time::Instant::now() > deadline {
                break scratch;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        assert_eq!(scratch.len(), 1, "the copy of the database it tests");
        setup.failed_with("preflight_timeout").await;
    }

    #[tokio::test]
    async fn a_backup_or_export_in_progress_keeps_an_install_from_starting() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        let held = setup
            .app
            .state
            .admin_downloads
            .clone()
            .try_acquire_owned()
            .unwrap();
        assert_error(
            setup.install("9.9.9").await,
            StatusCode::CONFLICT,
            "download_in_progress",
        )
        .await;
        assert_eq!(setup.fake.requests(), 0, "refused before it asked GitHub");
        drop(held);
        setup.installing("9.9.9").await;
        setup.restart_requested().await;
    }

    #[tokio::test]
    async fn an_install_is_refused_when_it_cannot_or_should_not_run() {
        // No release key: refused before anything connects.
        let setup = setup().await;
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        setup
            .app
            .state
            .updates
            .use_source(ReleaseSource::serving(&setup.base, TrustRoots::new([], [])).unwrap());
        assert_error(
            setup.install("9.9.9").await,
            StatusCode::CONFLICT,
            "update_not_supported",
        )
        .await;
        assert_eq!(setup.fake.requests(), 0);
        assert!(!setup.layout().updates().exists());

        let setup = super::checks::setup().await;
        if !installable_here(&setup) {
            return;
        }
        // Every install below asks GitHub again.
        setup.again();
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        // Not a version.
        for bad in ["v9.9.9", "9.9", "latest", "9.9.9-rc.1", ""] {
            let response = setup.install(bad).await;
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let body = body_json(response).await;
            assert_eq!(
                (&body["error"]["code"], &body["error"]["field"]),
                (&json!("invalid_body"), &json!("version")),
                "{body}"
            );
        }
        // A data directory that can't hold programs: refused before anything connects.
        setup.app.state.updates.set_disk(Some(Disk {
            free_bytes: None,
            noexec: true,
        }));
        assert_error(
            setup.install("9.9.9").await,
            StatusCode::CONFLICT,
            "update_not_supported",
        )
        .await;
        setup.app.state.updates.set_disk(None);
        // A state the commit couldn't go on from (an installed release active while the image's
        // binary runs): refused before anything connects, not after the job.
        launch_state::init(&setup.layout()).unwrap();
        launch_state::write(
            &setup.layout(),
            &LaunchState {
                active: Some(v("0.0.1")),
                ..LaunchState::default()
            },
        )
        .unwrap();
        assert_error(
            setup.install("9.9.9").await,
            StatusCode::CONFLICT,
            "update_restart_needed",
        )
        .await;
        assert_eq!(setup.fake.requests(), 0);
        // A rollback a start couldn't show to DMs yet (`status.json` couldn't take it): a trial is
        // written without it, so the next start records it first.
        launch_state::write(
            &setup.layout(),
            &LaunchState {
                rolled_back: Some(RolledBack {
                    version: v("0.0.2"),
                    to: None,
                    at: 1,
                    reason: RollbackReason::DidNotStart,
                }),
                ..LaunchState::default()
            },
        )
        .unwrap();
        assert_error(
            setup.install("9.9.9").await,
            StatusCode::CONFLICT,
            "update_restart_needed",
        )
        .await;
        // A state lost beside an installed release, which the next start's launcher rebuilds it
        // from: nothing writes one over that.
        std::fs::remove_file(setup.layout().launch_file()).unwrap();
        let installed = setup.layout().version_dir(&v("0.0.2"));
        std::fs::create_dir(&installed).unwrap();
        assert_error(
            setup.install("9.9.9").await,
            StatusCode::CONFLICT,
            "update_restart_needed",
        )
        .await;
        assert_eq!(launch_state::read(&setup.layout()).unwrap(), Stored::Missing);
        assert_eq!(setup.fake.requests(), 0);
        std::fs::remove_dir(&installed).unwrap();
        launch_state::write(&setup.layout(), &LaunchState::default()).unwrap();
        // No longer the latest release: asked again, and what GitHub says now is remembered.
        assert_error(setup.install("9.9.8").await, StatusCode::CONFLICT, "update_stale").await;
        assert_eq!(setup.status().await["available"]["version"], "9.9.9");
        assert_error(
            setup.install(version::current()).await,
            StatusCode::CONFLICT,
            "update_stale",
        )
        .await;
        // A release that needs a new image, for any reason.
        let mut image = release("9.9.9");
        image["imageRequired"] = json!({"base": "Pull the new image.", "rag": "Pull the new image."});
        let mut runtime = release("9.9.9");
        runtime["runtime"] = json!("debian-forky.1");
        let mut launcher = release("9.9.9");
        launcher["requiresLauncher"] = json!(99);
        for manifest in [image, runtime, launcher] {
            setup.fake.publish(&setup.key, &manifest);
            assert_error(
                setup.install("9.9.9").await,
                StatusCode::CONFLICT,
                "update_needs_image",
            )
            .await;
        }
        // A release without a binary for this platform and build.
        let mut elsewhere = release("9.9.9");
        elsewhere["assets"].as_array_mut().unwrap().retain(|asset| {
            asset["target"] != version::TARGET.unwrap() || asset["variant"] != version::VARIANT
        });
        setup.fake.publish(&setup.key, &elsewhere);
        assert_error(
            setup.install("9.9.9").await,
            StatusCode::CONFLICT,
            "update_not_supported",
        )
        .await;
        // A release that no longer verifies.
        setup.fake.publish_files(
            "v9.9.9",
            &Key::new(),
            &release("9.9.9"),
            "loreforge-release 9.9.9",
        );
        assert_error(
            setup.install("9.9.9").await,
            StatusCode::BAD_GATEWAY,
            "update_unverified",
        )
        .await;
        // GitHub out of reach.
        setup
            .fake
            .answer(LATEST, Answer::new(StatusCode::BAD_GATEWAY, ""));
        assert_error(
            setup.install("9.9.9").await,
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
        )
        .await;
        // GitHub's rate limit, passed on; then nothing is asked while it lasts, however often a
        // DM tries.
        setup.fake.answer(
            LATEST,
            Answer::new(StatusCode::TOO_MANY_REQUESTS, "").with("retry-after", "30"),
        );
        let response = setup.install("9.9.9").await;
        assert_eq!(header(&response, "retry-after"), Some("30"));
        assert_error(response, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
        let asked = setup.fake.count(LATEST);
        for _ in 0..3 {
            let response = setup.install("9.9.9").await;
            let left: u64 = header(&response, "retry-after").unwrap().parse().unwrap();
            assert!(left <= 30, "{left}");
            assert_error(response, StatusCode::TOO_MANY_REQUESTS, "rate_limited").await;
        }
        assert_eq!(setup.fake.count(LATEST), asked);
        // Nothing was started by any of them.
        let view = setup.status().await;
        assert!(
            view.get("job").is_none() && view.get("lastResult").is_none(),
            "{view}"
        );
        assert_eq!(setup.leftovers(), Vec::<String>::new());

        // With checks off, nothing connects, and the status says installs can't be made.
        let off = setup_with(&[("UPDATE_CHECK", "off")]).await;
        off.fake
            .publish_release(&off.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        assert_error(
            off.install("9.9.9").await,
            StatusCode::CONFLICT,
            "update_checks_off",
        )
        .await;
        assert_eq!(off.fake.requests(), 0);
        assert_eq!(
            off.status().await["install"],
            json!({"supported": false, "reason": "checksOff"})
        );
    }

    #[tokio::test]
    async fn an_install_goes_by_a_check_made_within_the_minute() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        setup.checked().await;
        assert_eq!(setup.fake.requests(), 3);
        // The check's verified release: GitHub isn't asked again, only the download is fetched.
        setup.installing("9.9.9").await;
        setup.restart_requested().await;
        assert_eq!(setup.fake.count(LATEST), 1);
        assert_eq!(setup.fake.requests(), 4);
        setup.app.state.updates.take_prepared().unwrap().abandon().await;
        setup.failed_with("interrupted").await;

        // What an install found is what a check within the minute answers.
        let setup = super::checks::setup().await;
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        setup
            .fake
            .answer(LATEST, Answer::new(StatusCode::INTERNAL_SERVER_ERROR, ""));
        assert_error(
            setup.check().await,
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
        )
        .await;
        setup.again();
        setup.fake.publish(&setup.key, &release("9.9.10"));
        assert_error(setup.install("9.9.9").await, StatusCode::CONFLICT, "update_stale").await;
        setup
            .app
            .state
            .updates
            .set_min_check_interval(loreforge_server::update::MIN_CHECK_INTERVAL);
        let asked = setup.fake.requests();
        assert_eq!(setup.checked().await["available"]["version"], "9.9.10");
        assert_eq!(
            setup.fake.requests(),
            asked,
            "the install's answer, not the failed check's"
        );
    }

    #[tokio::test]
    async fn a_command_that_has_the_database_open_holds_the_restart_back() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        let data_dir = setup.app.state.config.data_dir.clone();
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        let command = command_lock::hold_shared(&data_dir).await.unwrap();
        setup.installing("9.9.9").await;
        setup.at_step("restart").await;
        let restart = setup.app.state.updates.restart_requested();
        tokio::pin!(restart);
        assert!(
            tokio::time::timeout(Duration::from_millis(500), &mut restart)
                .await
                .is_err(),
            "the restart waits while the command has the database open"
        );
        drop(command);
        tokio::time::timeout(JOB_PATIENCE, restart).await.unwrap();
        assert!(setup.commit().await.committed().is_some());

        // One that keeps it open past the limit fails the install; the server serves on.
        let setup = super::checks::setup().await;
        let data_dir = setup.app.state.config.data_dir.clone();
        setup.app.state.updates.set_job_limits(JobLimits {
            commands: Duration::from_secs(1),
            ..JobLimits::DEFAULT
        });
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        let command = command_lock::hold_shared(&data_dir).await.unwrap();
        setup.installing("9.9.9").await;
        setup.failed_with("busy").await;
        drop(command);
    }

    #[tokio::test]
    async fn an_install_the_server_stops_during_is_given_up() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        let hangs = b"#!/bin/sh\nexec sleep 60\n".to_vec();
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(&hangs));
        setup.installing("9.9.9").await;
        setup.at_step("test").await;
        // SIGTERM: the job stops at once, and its files go.
        setup.app.state.shutdown.cancel();
        setup.failed_with("interrupted").await;

        // A ready install the server stops before it restarts.
        let setup = super::checks::setup().await;
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        setup.installing("9.9.9").await;
        setup.restart_requested().await;
        setup.app.state.updates.take_prepared().unwrap().abandon().await;
        setup.failed_with("interrupted").await;
        drop(command_lock::try_exclusive(&setup.app.state.config.data_dir).unwrap());
    }

    #[tokio::test]
    async fn the_test_runs_on_a_copy_in_a_scratch_directory_never_on_the_database() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        assert_eq!(setup.edit("Aldmere").await, StatusCode::CREATED);
        let notes = tempfile::tempdir().unwrap();
        let record = notes.path().join("preflight.txt");
        // A release whose test writes down what it was given, then empties the database it was
        // handed: were that the live one, the wiki would lose it.
        let binary = format!(
            "#!/bin/sh\nif [ \"$1\" = preflight ]; then\n  {{ printf '%s\\n' \"$@\"; echo \"DATA_DIR=$DATA_DIR\"; echo \"LAUNCHED=${{LOREFORGE_LAUNCHED-unset}}\"; echo \"TRIAL=${{LOREFORGE_TRIAL-unset}}\"; }} > '{}'\n  : > \"$3\"\n  echo '{{\"ok\":true,\"version\":\"9.9.9\",\"migrations\":0,\"unreadable\":0,\"elapsedMs\":1}}'\n  exit 0\nfi\nexit 1\n",
            record.display()
        );
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(binary.as_bytes()));
        setup.installing("9.9.9").await;
        setup.restart_requested().await;

        let lines: Vec<String> = std::fs::read_to_string(&record)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert_eq!(lines.len(), 6, "{lines:?}");
        assert_eq!(lines[..2], ["preflight", "--database"]);
        let copy = std::path::Path::new(&lines[2]);
        let scratch = copy.parent().unwrap();
        assert_eq!(copy.file_name().unwrap(), "loreforge.db");
        assert_eq!(scratch.parent().unwrap(), setup.layout().updates());
        assert!(
            scratch
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".preflight-"),
            "{lines:?}"
        );
        assert_eq!(lines[3], format!("DATA_DIR={}", scratch.display()));
        assert_eq!(lines[4..], ["LAUNCHED=1", "TRIAL=unset"]);
        // The scratch copy is gone, and the live database is whole, with its data.
        assert!(!scratch.exists());
        let check: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(&setup.app.db.reader)
            .await
            .unwrap();
        assert_eq!(check, "ok");
        assert_eq!(setup.edit("Brightwater").await, StatusCode::CREATED);
        setup.app.state.updates.take_prepared().unwrap().abandon().await;
    }

    #[tokio::test]
    async fn a_snapshot_that_fails_undoes_the_install_and_restarts_without_it() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        setup.installing("9.9.9").await;
        setup.restart_requested().await;
        let prepared = setup.app.state.updates.take_prepared().unwrap();
        // VACUUM INTO refuses a file that is there already and isn't empty.
        std::fs::write(prepared.staging().join("rollback.db"), b"in the way").unwrap();
        let Err(restart) = prepared.snapshot(&setup.app.db, &CancellationToken::new()).await else {
            panic!("the snapshot was taken");
        };
        assert_eq!(restart.committed(), None);
        assert_eq!(setup.leftovers(), Vec::<String>::new());
        assert_eq!(setup.launch_state(), LaunchState::default());
        let result = setup.stored_status().last_result.unwrap();
        assert_eq!(
            (result.kind, result.reason.as_deref()),
            (ResultKind::Failed, Some("snapshot_failed"))
        );
        assert!(setup.stored_status().pending.is_none());
        assert!(setup.app.db.writer.is_closed() && setup.app.db.reader.is_closed());
        drop(restart);
        drop(command_lock::try_exclusive(&setup.app.state.config.data_dir).unwrap());

        // The snapshot is taken on the writer connection: while that is in use past the limit,
        // there is none.
        let setup = super::checks::setup().await;
        setup.app.state.updates.set_job_limits(JobLimits {
            writer: Duration::from_millis(500),
            ..JobLimits::DEFAULT
        });
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        setup.installing("9.9.9").await;
        setup.restart_requested().await;
        let prepared = setup.app.state.updates.take_prepared().unwrap();
        let writer = setup.app.db.writer.acquire().await.unwrap();
        let held = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await;
            drop(writer);
        });
        let started = std::time::Instant::now();
        assert!(
            prepared
                .snapshot(&setup.app.db, &CancellationToken::new())
                .await
                .is_err()
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        held.await.unwrap();
        assert_eq!(setup.leftovers(), Vec::<String>::new());
        assert_eq!(
            setup.stored_status().last_result.unwrap().reason.as_deref(),
            Some("snapshot_failed")
        );
    }

    #[tokio::test]
    async fn a_stop_asked_for_during_the_restart_is_honoured() {
        use loreforge_server::update::apply::{Ending, Prepared, finish};

        /// An install ready to restart into 9.9.9; `None` where installs can't run.
        async fn ready(limits: JobLimits) -> Option<(Setup, Prepared)> {
            let setup = setup().await;
            if !installable_here(&setup) {
                return None;
            }
            setup.app.state.updates.set_job_limits(limits);
            setup
                .fake
                .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
            setup.installing("9.9.9").await;
            setup.restart_requested().await;
            let prepared = setup.app.state.updates.take_prepared().unwrap();
            Some((setup, prepared))
        }

        /// The install was given up and its snapshot removed: nothing is committed, the database is
        /// closed, and commands may have it again.
        fn given_up(setup: &Setup, case: &str) {
            let stored = setup.stored_status();
            let result = stored.last_result.unwrap();
            assert_eq!(
                (result.kind, result.reason.as_deref()),
                (ResultKind::Failed, Some("interrupted")),
                "{case}"
            );
            assert!(stored.pending.is_none(), "{case}");
            assert_eq!(setup.leftovers(), Vec::<String>::new(), "{case}");
            assert_eq!(setup.launch_state(), LaunchState::default(), "{case}");
            assert!(setup.app.db.writer.is_closed(), "{case}");
            drop(command_lock::try_exclusive(&setup.app.state.config.data_dir).unwrap());
        }

        // Before the snapshot.
        let Some((setup, prepared)) = ready(JobLimits::DEFAULT).await else {
            return;
        };
        let stop = CancellationToken::new();
        stop.cancel();
        assert!(matches!(
            finish(prepared, &setup.app.db, &stop).await,
            Ending::Stop
        ));
        given_up(&setup, "before the snapshot");

        // While the snapshot waits for the writer: it stops waiting at once, rather than when the
        // writer comes free or its wait is over. (Closing the database still waits a moment for
        // the connection held here.)
        let Some((setup, prepared)) = ready(JobLimits {
            writer: Duration::from_secs(60),
            ..JobLimits::DEFAULT
        })
        .await
        else {
            return;
        };
        let writer = setup.app.db.writer.acquire().await.unwrap();
        let stop = CancellationToken::new();
        let started = std::time::Instant::now();
        let ending = tokio::join!(finish(prepared, &setup.app.db, &stop), async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            stop.cancel();
        })
        .0;
        assert!(matches!(ending, Ending::Stop));
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{:?}",
            started.elapsed()
        );
        drop(writer);
        given_up(&setup, "waiting for the writer");

        // Between the snapshot and the commit.
        let Some((setup, prepared)) = ready(JobLimits::DEFAULT).await else {
            return;
        };
        let snapshotted = prepared
            .snapshot(&setup.app.db, &CancellationToken::new())
            .await
            .unwrap();
        snapshotted.abandon(&setup.app.db).await;
        given_up(&setup, "between the snapshot and the commit");

        // After the commit: the restart tells `main` about a stop asked for until it would exec,
        // and `main` then ends the process instead; the trial is committed, and starts with the
        // next start.
        let Some((setup, prepared)) = ready(JobLimits::DEFAULT).await else {
            return;
        };
        let stop = CancellationToken::new();
        let Ending::Restart(restart) = finish(prepared, &setup.app.db, &stop).await else {
            panic!("no restart");
        };
        assert_eq!(restart.committed(), Some(&v("9.9.9")));
        assert!(!restart.stop_asked());
        stop.cancel();
        assert!(restart.stop_asked());
        assert_eq!(setup.launch_state().trial.unwrap().version, v("9.9.9"));
        assert_eq!(setup.leftovers(), ["9.9.9"]);
        drop(restart);
        drop(command_lock::try_exclusive(&setup.app.state.config.data_dir).unwrap());
    }

    #[tokio::test]
    async fn only_a_dm_s_own_request_checks_or_installs() {
        use axum::http::Request;

        let setup = setup().await;
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        let player = setup.app.invite_player(&setup.dm, "tobin", "Tobin").await;
        let install = json!({"version": "9.9.9"});
        for (path, body) in [
            ("/api/v1/admin/updates/check", None),
            ("/api/v1/admin/updates/install", Some(install.clone())),
        ] {
            // A player.
            assert_error(
                setup
                    .app
                    .call(Method::POST, path, Some(&player.cookie), body.clone())
                    .await,
                StatusCode::FORBIDDEN,
                "forbidden",
            )
            .await;
            // A DM viewing as a player.
            let response = setup
                .app
                .call_viewing_as(
                    Method::POST,
                    path,
                    Some(&setup.dm.cookie),
                    &player.id.to_string(),
                    body.clone(),
                )
                .await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            // A DM's session sent from another site.
            let request = Request::builder()
                .method(Method::POST)
                .uri(path)
                .header("origin", "https://elsewhere.example")
                .header("cookie", &setup.dm.cookie)
                .header("content-type", "application/json")
                .body(Body::from(
                    body.as_ref().map(ToString::to_string).unwrap_or_default(),
                ))
                .unwrap();
            assert_eq!(setup.app.send(request).await.status(), StatusCode::FORBIDDEN);
        }
        assert_eq!(setup.fake.requests(), 0, "GitHub was never asked");
        assert!(!setup.layout().updates().exists(), "nothing was written");
    }

    #[tokio::test]
    async fn a_download_that_stalls_is_given_up_and_says_nothing_about_the_instance() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        let signed = Signed::of(&vec![7; 64 * 1024]);
        let manifest = setup.fake.publish_release(&setup.key, "9.9.9", &signed);
        let served = manifest["assets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|asset| asset["target"] == version::TARGET.unwrap() && asset["variant"] == version::VARIANT)
            .unwrap()["file"]
            .as_str()
            .unwrap()
            .to_owned();
        let path = file("v9.9.9", &served);
        setup
            .fake
            .answer(&path, Answer::new(StatusCode::OK, signed.gz.clone()).stalls());
        setup.app.state.updates.use_source(
            ReleaseSource::serving(&setup.base, setup.key.roots())
                .unwrap()
                .with_download_read_timeout(Duration::from_millis(500)),
        );
        let started = std::time::Instant::now();
        setup.installing("9.9.9").await;
        setup.failed_with("unavailable").await;
        assert!(started.elapsed() < Duration::from_secs(20));
        // The download said no more about the instance than a check does.
        let headers = setup.fake.last_headers(&path);
        assert_eq!(headers["user-agent"], "Loreforge-updater");
        for name in ["cookie", "referer", "authorization", "x-github-api-version"] {
            assert!(headers.get(name).is_none(), "{name}");
        }
    }

    #[tokio::test]
    async fn a_backup_that_cannot_be_made_stops_the_install() {
        let setup = setup().await;
        if !installable_here(&setup) {
            return;
        }
        // `backups` is a file: no backup can go there.
        std::fs::write(setup.app.state.config.data_dir.join("backups"), b"in the way").unwrap();
        setup
            .fake
            .publish_release(&setup.key, "9.9.9", &Signed::of(SCRIPT.as_bytes()));
        setup.installing("9.9.9").await;
        setup.failed_with("backup").await;
    }

    #[tokio::test]
    async fn a_job_left_pending_by_a_server_that_stopped_is_settled_at_the_next_start() {
        use loreforge_server::update::keys::TrustRoots;
        use loreforge_server::update::manifest::Host;
        use loreforge_server::update::status::Pending;
        use loreforge_server::update::trial::{self, Context};

        let setup = setup().await;
        let layout = setup.layout();
        let pending = |version: &str| Pending {
            version: version.to_owned(),
            from: Some("0.0.1".to_owned()),
            step: loreforge_domain::admin::UpdateJobStep::Backup,
            started_at: 1,
        };
        let context = Context {
            launched: false,
            running: None,
            host: Host::this(),
            roots: TrustRoots::new([], []),
            now_ms: 42,
        };
        // Killed during its install: interrupted.
        setup
            .app
            .state
            .updates
            .change_status(|status| status.pending = Some(pending("9.9.9")))
            .unwrap();
        let done = trial::reconcile(&layout, &context).unwrap();
        assert_eq!(done.job.unwrap().reason.as_deref(), Some("interrupted"));
        let view = setup.status().await;
        assert_eq!(
            view["lastResult"],
            json!({"kind": "failed", "from": "0.0.1", "to": "9.9.9", "at": 42, "reason": "interrupted"})
        );
        assert!(setup.stored_status().pending.is_none());

        // Its trial confirmed, and only the record of that was lost: updated.
        setup
            .app
            .state
            .updates
            .change_status(|status| status.pending = Some(pending("9.9.9")))
            .unwrap();
        launch_state::write(
            &layout,
            &LaunchState {
                active: Some(v("9.9.9")),
                ..LaunchState::default()
            },
        )
        .unwrap();
        let launched = Context {
            launched: true,
            running: Some(v("9.9.9")),
            ..context.clone()
        };
        trial::reconcile(&layout, &launched).unwrap();
        assert_eq!(
            setup.status().await["lastResult"],
            json!({"kind": "updated", "from": "0.0.1", "to": "9.9.9", "at": 42})
        );
        assert!(setup.stored_status().pending.is_none());

        // Its trial still pending: the trial settles it.
        setup
            .app
            .state
            .updates
            .change_status(|status| status.pending = Some(pending("9.9.10")))
            .unwrap();
        launch_state::write(
            &layout,
            &LaunchState {
                active: Some(v("9.9.9")),
                trial: Some(Trial {
                    version: v("9.9.10"),
                    from: Some(v("9.9.9")),
                    attempts: 1,
                    deadline_secs: 300,
                    started_at: 1,
                }),
                rolled_back: None,
            },
        )
        .unwrap();
        let on_trial = Context {
            running: Some(v("9.9.10")),
            ..launched
        };
        assert_eq!(trial::reconcile(&layout, &on_trial).unwrap().job, None);
        assert_eq!(setup.stored_status().pending.unwrap().version, "9.9.10");
    }
}
