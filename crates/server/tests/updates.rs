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
    }

    impl Answer {
        fn new(status: StatusCode, body: impl Into<Vec<u8>>) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: body.into(),
                chunked: false,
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
        let body = if answer.chunked {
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
}
