//! The one-click install of Sourcebooks (ADR-153) and of the Assistant's model server (ADR-155)
//! against a fake module manager that speaks the manager's
//! API (`crates/modman/src/api.rs`) and records every request it gets.

#![cfg(feature = "rag")]
// The fake manager is an axum app of its own, outside the INV-2 plumbing the bans guard.
#![allow(clippy::unwrap_used, clippy::disallowed_methods, clippy::disallowed_types)]

mod common;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use common::{Actor, TestApp, assert_error, body_json};
use loreforge_server::repo::modules;
use serde_json::{Value, json};
use tempfile::TempDir;

const MANAGER_TOKEN: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
const MODULE: &str = "/api/v1/admin/modules/sourcebooks";
const ASSISTANT: &str = "/api/v1/admin/modules/assistant";
const RAG_TOKEN: &str = "fixture-token-0123456789abcdef-0123456789";

// ---- the fake manager ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Call {
    method: Method,
    path: String,
    bearer: Option<String>,
    body: Option<Value>,
}

struct Fake {
    calls: Mutex<Vec<Call>>,
    /// What the manager shows of each module, by key.
    statuses: Mutex<HashMap<String, Value>>,
    /// Answer install and uninstall with 409 `busy`.
    busy: Mutex<bool>,
    /// Answer every request about this module as an older manager would: 404 `unknown_module`.
    unknown: Mutex<Option<String>>,
    /// The shared parts the assistant's status and preflight show.
    components: Mutex<Value>,
}

impl Fake {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            statuses: Mutex::new(HashMap::from([
                ("sourcebooks".to_owned(), status("not_installed", false, None)),
                ("assistant".to_owned(), assistant_status("not_installed", None)),
            ])),
            busy: Mutex::new(false),
            unknown: Mutex::new(None),
            components: Mutex::new(json!([])),
        }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn calls_to(&self, method: Method, suffix: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| call.method == method && call.path.ends_with(suffix))
            .collect()
    }

    fn set(&self, status: Value) {
        self.set_for("sourcebooks", status);
    }

    fn set_for(&self, key: &str, status: Value) {
        self.statuses.lock().unwrap().insert(key.to_owned(), status);
    }

    fn status_of(&self, key: &str) -> Value {
        let mut status = self.statuses.lock().unwrap().get(key).cloned().unwrap();
        status["components"] = self.components.lock().unwrap().clone();
        status
    }

    /// Ends the running job.
    fn finish(&self, module_state: &str, error: Option<Value>) {
        self.finish_for("sourcebooks", module_state, error);
    }

    fn finish_for(&self, key: &str, module_state: &str, error: Option<Value>) {
        let mut statuses = self.statuses.lock().unwrap();
        let status = statuses.get_mut(key).unwrap();
        let mut job = status["job"].clone();
        job["state"] = json!(if error.is_some() { "failed" } else { "succeeded" });
        job["finishedAt"] = json!(1_700_000_600_000_u64);
        for step in job["steps"].as_array_mut().unwrap() {
            step["state"] = json!("done");
        }
        if let Some(error) = error {
            job["error"] = error;
        }
        status["state"] = json!(module_state);
        status["job"] = job;
    }
}

fn job(key: &str, action: &str) -> Value {
    let steps: &[&str] = if action == "install" {
        &[
            "check",
            "build",
            "pull",
            "create",
            "models",
            "language_model",
            "start",
        ]
    } else {
        &["stop", "library", "models", "images"]
    };
    json!({
        "id": 1,
        "module": key,
        "action": action,
        "state": "running",
        "steps": steps
            .iter()
            .enumerate()
            .map(|(n, name)| json!({"name": name, "state": if n == 0 { "running" } else { "pending" }}))
            .collect::<Vec<_>>(),
        "startedAt": 1_700_000_000_000_u64,
    })
}

fn status(state: &str, library: bool, job: Option<Value>) -> Value {
    json!({
        "key": "sourcebooks",
        "state": state,
        "containers": [],
        "library": {"present": library, "hostFolder": false},
        "models": {"present": false, "hostFolder": false},
        "job": job,
    })
}

fn assistant_status(state: &str, job: Option<Value>) -> Value {
    json!({
        "key": "assistant",
        "state": state,
        "containers": [],
        "library": {"present": false, "hostFolder": false},
        "models": {"present": true, "hostFolder": false},
        "job": job,
    })
}

/// A shared model server as the manager's status shows it.
fn ollama(image: &str, outdated: bool, used_by: &[&str]) -> Value {
    json!([{
        "key": "ollama", "present": true, "running": true, "image": image,
        "outdated": outdated, "gpu": true, "onGateway": true, "usedBy": used_by,
    }])
}

fn refused(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error": {"code": code, "message": "no"}}))).into_response()
}

fn record(fake: &Fake, method: Method, path: String, headers: &HeaderMap, body: &Bytes) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::to_owned);
    let authorized = bearer.as_deref() == Some(MANAGER_TOKEN);
    fake.calls.lock().unwrap().push(Call {
        method,
        path,
        bearer,
        body: serde_json::from_slice(body).ok(),
    });
    authorized
}

async fn get_status(State(fake): State<Arc<Fake>>, Path(key): Path<String>, headers: HeaderMap) -> Response {
    if !record(
        &fake,
        Method::GET,
        format!("/v1/modules/{key}"),
        &headers,
        &Bytes::new(),
    ) {
        return refused(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if fake.unknown.lock().unwrap().as_deref() == Some(key.as_str()) {
        return refused(StatusCode::NOT_FOUND, "unknown_module");
    }
    Json(fake.status_of(&key)).into_response()
}

async fn get_preflight(
    State(fake): State<Arc<Fake>>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/v1/modules/{key}/preflight");
    if !record(&fake, Method::GET, path, &headers, &Bytes::new()) {
        return refused(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if fake.unknown.lock().unwrap().as_deref() == Some(key.as_str()) {
        return refused(StatusCode::NOT_FOUND, "unknown_module");
    }
    let mut view = json!({
        "key": key,
        "dockerVersion": "27.3.1",
        "gpu": true,
        "freeBytes": 120_000_000_000_u64,
        "neededBytes": 40_000_000_000_u64,
        "enoughSpace": true,
        "existing": {"containers": false, "image": true, "library": true, "models": false},
    });
    if key == "assistant" {
        view["components"] = fake.components.lock().unwrap().clone();
    }
    Json(view).into_response()
}

async fn start_job(fake: &Fake, action: &str, key: &str, headers: &HeaderMap, body: &Bytes) -> Response {
    let path = format!("/v1/modules/{key}/{action}");
    if !record(fake, Method::POST, path, headers, body) {
        return refused(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if *fake.busy.lock().unwrap() {
        return refused(StatusCode::CONFLICT, "busy");
    }
    if fake.unknown.lock().unwrap().as_deref() == Some(key) {
        return refused(StatusCode::NOT_FOUND, "unknown_module");
    }
    let job = job(key, action);
    let state = if action == "install" {
        "installing"
    } else {
        "uninstalling"
    };
    fake.set_for(
        key,
        if key == "assistant" {
            assistant_status(state, Some(job.clone()))
        } else {
            status(state, true, Some(job.clone()))
        },
    );
    (StatusCode::ACCEPTED, Json(job)).into_response()
}

async fn post_install(
    State(fake): State<Arc<Fake>>,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    start_job(&fake, "install", &key, &headers, &body).await
}

async fn post_uninstall(
    State(fake): State<Arc<Fake>>,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    start_job(&fake, "uninstall", &key, &headers, &body).await
}

async fn start(fake: Arc<Fake>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new()
        .route("/v1/modules/{key}", get(get_status))
        .route("/v1/modules/{key}/preflight", get(get_preflight))
        .route("/v1/modules/{key}/install", post(post_install))
        .route("/v1/modules/{key}/uninstall", post(post_uninstall))
        .with_state(fake);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

struct Setup {
    app: TestApp,
    dm: Actor,
    player: Actor,
    fake: Arc<Fake>,
    /// Holds the manager's token file.
    auth: TempDir,
}

impl Setup {
    fn token_file(&self) -> PathBuf {
        self.auth.path().join("token")
    }

    async fn row(&self) -> Option<String> {
        modules::find_state(&self.app.db.reader, "sourcebooks")
            .await
            .unwrap()
    }

    async fn set_row(&self, state: &str) {
        let mut conn = self.app.db.write().await.unwrap();
        modules::set_state(&mut conn, "sourcebooks", state, 1)
            .await
            .unwrap();
        conn.commit().await.unwrap();
    }

    async fn assistant_row(&self) -> Option<String> {
        modules::find_state(&self.app.db.reader, "assistant")
            .await
            .unwrap()
    }

    async fn set_row_of(&self, key: &str, state: &str) {
        let mut conn = self.app.db.write().await.unwrap();
        modules::set_state(&mut conn, key, state, 1).await.unwrap();
        conn.commit().await.unwrap();
    }

    /// The Assistant's model server as the manager shows it; its row is settled on the way.
    async fn installer(&self) -> Value {
        let response = self
            .app
            .get_as(&format!("{ASSISTANT}/installer"), &self.dm.cookie)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    }

    async fn install_assistant(&self) -> axum::response::Response<axum::body::Body> {
        self.app
            .call(
                Method::POST,
                &format!("{ASSISTANT}/install"),
                Some(&self.dm.cookie),
                None,
            )
            .await
    }

    async fn uninstall_assistant(&self, delete_models: bool) -> axum::response::Response<axum::body::Body> {
        self.app
            .post(
                &format!("{ASSISTANT}/uninstall"),
                Some(&self.dm.cookie),
                json!({"deleteModels": delete_models}),
            )
            .await
    }

    fn source(&self) -> loreforge_server::chat::ActiveSource {
        self.app.state.chat.active().source
    }

    async fn module(&self) -> Value {
        let response = self.app.get_as(MODULE, &self.dm.cookie).await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    }

    async fn install(&self) -> axum::response::Response<axum::body::Body> {
        self.app
            .call(
                Method::POST,
                &format!("{MODULE}/install"),
                Some(&self.dm.cookie),
                None,
            )
            .await
    }

    async fn uninstall(&self, body: Value) -> axum::response::Response<axum::body::Body> {
        self.app
            .post(&format!("{MODULE}/uninstall"), Some(&self.dm.cookie), body)
            .await
    }
}

/// A server whose module manager is the fake; with `manual`, `RAG_URL` and `RAG_TOKEN` are set by
/// hand too.
async fn setup(manual: bool) -> Setup {
    setup_with(manual, &[]).await
}

/// As [`setup`], with more environment (the Assistant's `OLLAMA_URL`).
async fn setup_with(manual: bool, more: &[(&str, &str)]) -> Setup {
    let fake = Arc::new(Fake::new());
    let url = start(fake.clone()).await;
    let auth = tempfile::tempdir().unwrap();
    let token_file = auth.path().join("token");
    std::fs::write(&token_file, format!("{MANAGER_TOKEN}\n")).unwrap();
    let token_file = token_file.to_string_lossy().into_owned();
    let mut env = vec![
        ("MODMAN_URL", url.as_str()),
        ("MODMAN_TOKEN_FILE", token_file.as_str()),
    ];
    if manual {
        // Never asked in these tests.
        env.push(("RAG_URL", "http://127.0.0.1:9"));
        env.push(("RAG_TOKEN", RAG_TOKEN));
    }
    env.extend_from_slice(more);
    let app = TestApp::with_env(&env).await;
    let dm = app.setup_dm("gamemaster").await;
    let player = app.invite_player(&dm, "player-a", "Player A").await;
    fake.calls.lock().unwrap().clear();
    Setup {
        app,
        dm,
        player,
        fake,
        auth,
    }
}

/// The service's token the server made in its data directory.
fn made_token(app: &TestApp) -> String {
    std::fs::read_to_string(app.state.config.data_dir.join("sourcebooks.token"))
        .unwrap()
        .trim()
        .to_owned()
}

// ---- install and uninstall ----------------------------------------------------------------------

#[tokio::test]
async fn a_dm_installs_and_uninstalls_sourcebooks_with_one_click() {
    let rag = setup(false).await;
    assert_eq!(
        rag.module().await,
        json!({
            "enabled": false,
            "configured": false,
            "installer": {
                "reachable": true,
                "state": "notInstalled",
                "library": {"present": false, "hostFolder": false},
                "models": {"present": false, "hostFolder": false},
            },
        })
    );
    let check = rag
        .app
        .get_as(&format!("{MODULE}/install-check"), &rag.dm.cookie)
        .await;
    assert_eq!(check.status(), StatusCode::OK);
    assert_eq!(
        body_json(check).await,
        json!({
            "dockerVersion": "27.3.1",
            "gpu": true,
            "freeBytes": 120_000_000_000_u64,
            "neededBytes": 40_000_000_000_u64,
            "enoughSpace": true,
            "existing": {"containers": false, "image": true, "library": true, "models": false},
        })
    );
    // Not installed, it can't be switched on.
    let on = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_error(on, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    assert_eq!(rag.row().await, None);

    // Install: the manager gets the service's token, which the server made and kept.
    let started = rag.install().await;
    assert_eq!(started.status(), StatusCode::OK);
    let started = body_json(started).await;
    assert_eq!(started["enabled"], false);
    assert_eq!(started["installer"]["state"], "installing");
    assert_eq!(started["installer"]["job"]["action"], "install");
    assert_eq!(started["installer"]["job"]["state"], "running");
    assert_eq!(started["installer"]["job"]["steps"][5]["name"], "languageModel");
    let installs = rag.fake.calls_to(Method::POST, "/install");
    assert_eq!(installs.len(), 1);
    let token = made_token(&rag.app);
    assert_eq!(token.len(), 64);
    assert_eq!(installs[0].body, Some(json!({"token": token})));
    assert_eq!(installs[0].bearer.as_deref(), Some(MANAGER_TOKEN));
    assert_eq!(rag.row().await.as_deref(), Some("installing"));

    // While it runs: off, and nothing else starts.
    let module = rag.module().await;
    assert_eq!(module["enabled"], false);
    assert_eq!(module["installer"]["job"]["state"], "running");
    assert_error(rag.install().await, StatusCode::CONFLICT, "busy").await;
    let switch = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_error(switch, StatusCode::CONFLICT, "busy").await;
    assert_error(
        rag.uninstall(json!({"deleteLibrary": false, "deleteModels": false}))
            .await,
        StatusCode::CONFLICT,
        "busy",
    )
    .await;
    assert_eq!(rag.fake.calls_to(Method::POST, "/install").len(), 1);
    assert!(rag.fake.calls_to(Method::POST, "/uninstall").is_empty());
    assert_eq!(rag.row().await.as_deref(), Some("installing"));

    // Done: on.
    rag.fake.finish("installed", None);
    let module = rag.module().await;
    assert_eq!(module["enabled"], true);
    assert_eq!(module["installer"]["state"], "installed");
    assert_eq!(module["installer"]["job"]["state"], "succeeded");
    assert_eq!(rag.row().await.as_deref(), Some("installed"));
    // The DM can switch it off and on again while it stays installed.
    let off = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_eq!(body_json(off).await["enabled"], false);
    let on = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(body_json(on).await["enabled"], true);

    // Uninstall, keeping the models: off at once, and not installed once it has ended.
    let removing = rag
        .uninstall(json!({"deleteLibrary": true, "deleteModels": false}))
        .await;
    assert_eq!(removing.status(), StatusCode::OK);
    let removing = body_json(removing).await;
    assert_eq!(removing["enabled"], false);
    assert_eq!(removing["installer"]["state"], "uninstalling");
    let uninstalls = rag.fake.calls_to(Method::POST, "/uninstall");
    assert_eq!(
        uninstalls[0].body,
        Some(json!({"deleteLibrary": true, "deleteModels": false}))
    );
    assert_eq!(rag.row().await.as_deref(), Some("uninstalling"));
    rag.fake.finish("not_installed", None);
    let module = rag.module().await;
    assert_eq!(module["enabled"], false);
    assert_eq!(module["installer"]["state"], "notInstalled");
    assert_eq!(rag.row().await.as_deref(), Some("not_installed"));

    // An install again hands over the same token.
    rag.install().await;
    let installs = rag.fake.calls_to(Method::POST, "/install");
    assert_eq!(installs[1].body, Some(json!({"token": token})));
}

#[tokio::test]
async fn a_failed_install_leaves_the_module_off_and_says_why() {
    let rag = setup(false).await;
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    rag.fake.finish(
        "failed",
        Some(json!({"code": "insufficient_disk", "step": "check", "detail": ["needs about 38 GiB, 12 GiB free"]})),
    );
    let module = rag.module().await;
    assert_eq!(module["enabled"], false);
    assert_eq!(module["installer"]["state"], "failed");
    assert_eq!(
        module["installer"]["job"]["error"],
        json!({"code": "insufficientDisk", "step": "check", "detail": ["needs about 38 GiB, 12 GiB free"]})
    );
    assert_eq!(rag.row().await.as_deref(), Some("failed"));
    // It can't be switched on, but installed again.
    let on = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_error(on, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    assert_eq!(rag.row().await.as_deref(), Some("installing"));
}

#[tokio::test]
async fn the_follower_settles_the_row_without_anyone_looking() {
    let rag = setup(false).await;
    rag.app
        .state
        .rag
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    rag.fake.finish("installed", None);
    let row = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if rag.row().await.as_deref() == Some("installed") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(row.is_ok(), "the row stayed {:?}", rag.row().await);
}

#[tokio::test]
async fn a_job_the_manager_forgot_is_settled_by_what_docker_shows() {
    // The server stopped during an install, and the manager was restarted after it finished.
    let rag = setup(false).await;
    rag.set_row("installing").await;
    rag.fake.set(status("installed", true, None));
    assert_eq!(rag.module().await["enabled"], true);
    assert_eq!(rag.row().await.as_deref(), Some("installed"));

    rag.set_row("uninstalling").await;
    rag.fake.set(status("failed", true, None));
    assert_eq!(rag.module().await["enabled"], false);
    assert_eq!(rag.row().await.as_deref(), Some("failed"));
}

#[tokio::test]
async fn a_hand_made_setup_hands_over_its_own_token() {
    let rag = setup(true).await;
    // No row: set up by hand, so on, and the manager shows the install it adopted.
    rag.fake.set(status("installed", true, None));
    let module = rag.module().await;
    assert_eq!(module["enabled"], true);
    assert_eq!(module["configured"], true);
    assert_eq!(module["installer"]["state"], "installed");

    rag.fake.set(status("not_installed", true, None));
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    let installs = rag.fake.calls_to(Method::POST, "/install");
    assert_eq!(installs[0].body, Some(json!({"token": RAG_TOKEN})));
    assert!(!rag.app.state.config.data_dir.join("sourcebooks.token").exists());
    // Set up by hand, it can be switched on whatever the manager shows, once the install ended.
    rag.fake
        .finish("failed", Some(json!({"code": "start_failed", "step": "start"})));
    assert_eq!(rag.module().await["enabled"], false);
    let on = rag
        .app
        .call(
            Method::PUT,
            MODULE,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(body_json(on).await["enabled"], true);
}

// ---- failures -----------------------------------------------------------------------------------

#[tokio::test]
async fn a_busy_manager_is_busy_and_changes_nothing() {
    let rag = setup(false).await;
    *rag.fake.busy.lock().unwrap() = true;
    assert_error(rag.install().await, StatusCode::CONFLICT, "busy").await;
    assert_error(
        rag.uninstall(json!({"deleteLibrary": false, "deleteModels": false}))
            .await,
        StatusCode::CONFLICT,
        "busy",
    )
    .await;
    assert_eq!(rag.row().await, None);
}

#[tokio::test]
async fn a_manager_that_is_gone_or_refuses_its_token_is_unavailable() {
    let rag = setup(false).await;
    // Its token file holds another token.
    std::fs::write(rag.token_file(), "0".repeat(64)).unwrap();
    assert_eq!(rag.module().await["installer"], json!({"reachable": false}));
    assert_error(
        rag.install().await,
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
    )
    .await;
    assert_eq!(rag.row().await, None);

    // No token file: the manager never started.
    std::fs::remove_file(rag.token_file()).unwrap();
    rag.fake.calls.lock().unwrap().clear();
    assert_eq!(rag.module().await["installer"], json!({"reachable": false}));
    let check = rag
        .app
        .get_as(&format!("{MODULE}/install-check"), &rag.dm.cookie)
        .await;
    assert_error(check, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    assert_error(
        rag.install().await,
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
    )
    .await;
    assert!(rag.fake.calls().is_empty(), "{:?}", rag.fake.calls());
    assert_eq!(rag.row().await, None);
}

#[tokio::test]
async fn without_a_module_manager_there_is_nothing_to_install() {
    let app = TestApp::new().await;
    let dm = app.setup_dm("gamemaster").await;
    let module = body_json(app.get_as(MODULE, &dm.cookie).await).await;
    assert_eq!(module, json!({"enabled": false, "configured": false}));
    for response in [
        app.get_as(&format!("{MODULE}/install-check"), &dm.cookie).await,
        app.call(Method::POST, &format!("{MODULE}/install"), Some(&dm.cookie), None)
            .await,
        app.post(
            &format!("{MODULE}/uninstall"),
            Some(&dm.cookie),
            json!({"deleteLibrary": false, "deleteModels": false}),
        )
        .await,
    ] {
        assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    }
}

// ---- access -------------------------------------------------------------------------------------

#[tokio::test]
async fn only_a_dm_s_own_session_installs_or_uninstalls() {
    let rag = setup(false).await;
    let uninstall = json!({"deleteLibrary": true, "deleteModels": true});
    for cookie in [None, Some(rag.player.cookie.as_str())] {
        let (status, code) = if cookie.is_some() {
            (StatusCode::FORBIDDEN, "forbidden")
        } else {
            (StatusCode::UNAUTHORIZED, "unauthenticated")
        };
        let check = rag
            .app
            .call(Method::GET, &format!("{MODULE}/install-check"), cookie, None)
            .await;
        assert_error(check, status, code).await;
        let install = rag
            .app
            .call(Method::POST, &format!("{MODULE}/install"), cookie, None)
            .await;
        assert_error(install, status, code).await;
        let remove = rag
            .app
            .call(
                Method::POST,
                &format!("{MODULE}/uninstall"),
                cookie,
                Some(uninstall.clone()),
            )
            .await;
        assert_error(remove, status, code).await;
    }
    let player = rag.player.id.to_string();
    let check = rag
        .app
        .call_viewing_as(
            Method::GET,
            &format!("{MODULE}/install-check"),
            Some(&rag.dm.cookie),
            &player,
            None,
        )
        .await;
    assert_error(check, StatusCode::FORBIDDEN, "forbidden").await;
    for (path, body) in [("install", None), ("uninstall", Some(uninstall.clone()))] {
        let viewing_as = rag
            .app
            .call_viewing_as(
                Method::POST,
                &format!("{MODULE}/{path}"),
                Some(&rag.dm.cookie),
                &player,
                body,
            )
            .await;
        assert_error(viewing_as, StatusCode::FORBIDDEN, "view_as_read_only").await;
    }
    assert!(rag.fake.calls().is_empty(), "{:?}", rag.fake.calls());
    assert_eq!(rag.row().await, None);
}

#[tokio::test]
async fn an_uninstall_says_what_to_delete() {
    let rag = setup(false).await;
    for bad in [
        json!({}),
        json!({"deleteLibrary": true}),
        json!({"deleteLibrary": true, "deleteModels": false, "deleteEverything": true}),
    ] {
        let response = rag.uninstall(bad.clone()).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    assert!(rag.fake.calls_to(Method::POST, "/uninstall").is_empty());
}

// ---- the Assistant's model server (ADR-155) -----------------------------------------------------

use loreforge_server::chat::ActiveSource;
use loreforge_server::chat::cloud::{self, CloudFile, CloudKey};

/// Switches the cloud model on, as the cloud routes would: its key file and its row.
async fn cloud_on(rag: &Setup) {
    cloud::write(
        &rag.app.state.config.data_dir,
        &CloudFile {
            key: CloudKey::new("sk-ant-0123456789abcdefghij"),
            hint: "ghij".to_owned(),
            model: "claude-opus-5-5".to_owned(),
            include_sourcebooks: false,
            daily_token_ceiling: 2_000_000,
            acknowledged_at: 1,
        },
    )
    .unwrap();
    rag.set_row_of("assistant_cloud", "installed").await;
}

#[tokio::test]
async fn assistant_install_end_to_end() {
    let rag = setup(false).await;
    // Nothing is set up yet: the chat has no model, whatever the manager's address.
    assert_eq!(rag.source(), ActiveSource::None);
    assert!(!rag.app.state.chat.available());
    assert_eq!(
        rag.installer().await,
        json!({
            "reachable": true,
            "state": "notInstalled",
            "library": {"present": false, "hostFolder": false},
            "models": {"present": true, "hostFolder": false},
        })
    );
    let check = rag
        .app
        .get_as(&format!("{ASSISTANT}/install-check"), &rag.dm.cookie)
        .await;
    assert_eq!(check.status(), StatusCode::OK);
    assert_eq!(body_json(check).await["dockerVersion"], "27.3.1");

    let started = rag.install_assistant().await;
    assert_eq!(started.status(), StatusCode::OK);
    let started = body_json(started).await;
    assert_eq!(started["state"], "installing");
    assert_eq!(started["job"]["action"], "install");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installing"));
    // The Assistant sends no token, and Sourcebooks' row and token file are not touched.
    let installs = rag.fake.calls_to(Method::POST, "/modules/assistant/install");
    assert_eq!(installs.len(), 1);
    assert_eq!(installs[0].body, Some(json!({})));
    assert_eq!(installs[0].bearer.as_deref(), Some(MANAGER_TOKEN));
    assert_eq!(rag.row().await, None);
    // While it runs there is no model.
    assert!(!rag.app.state.chat.available());
    assert_error(rag.install_assistant().await, StatusCode::CONFLICT, "busy").await;
    assert_error(rag.install().await, StatusCode::CONFLICT, "busy").await;
    assert_eq!(rag.fake.calls_to(Method::POST, "/install").len(), 1);

    // Done: the row is on, the manager has it set up, and the chat answers at the managed URL.
    rag.fake.finish_for("assistant", "installed", None);
    let view = rag.installer().await;
    assert_eq!(view["state"], "installed");
    assert_eq!(view["job"]["state"], "succeeded");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert_eq!(rag.source(), ActiveSource::LocalManaged);
    assert!(rag.app.state.chat.available());
    let status = body_json(rag.app.get_as("/api/v1/chat/status", &rag.dm.cookie).await).await;
    assert_eq!(status["available"], true);
}

#[tokio::test]
async fn assistant_install_failure_leaves_chat_unavailable() {
    let rag = setup(false).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    rag.fake.finish_for(
        "assistant",
        "failed",
        Some(json!({"code": "language_model_failed", "step": "language_model", "detail": ["no space"]})),
    );
    let view = rag.installer().await;
    assert_eq!(view["state"], "failed");
    assert_eq!(
        view["job"]["error"],
        json!({"code": "languageModelFailed", "step": "languageModel", "detail": ["no space"]})
    );
    assert_eq!(rag.assistant_row().await.as_deref(), Some("failed"));
    assert_eq!(rag.source(), ActiveSource::None);
    assert!(!rag.app.state.chat.available());
    // It can't be switched on with no model, and can be installed again.
    let on = rag
        .app
        .call(
            Method::PUT,
            ASSISTANT,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_error(on, StatusCode::CONFLICT, "assistant_not_set_up").await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
}

#[tokio::test]
async fn busy_while_either_module_installs() {
    let rag = setup(false).await;
    // Sourcebooks installs: the Assistant waits, and the other way round.
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    assert_error(rag.install_assistant().await, StatusCode::CONFLICT, "busy").await;
    assert_error(rag.uninstall_assistant(false).await, StatusCode::CONFLICT, "busy").await;
    assert!(
        rag.fake
            .calls_to(Method::POST, "/modules/assistant/install")
            .is_empty()
    );
    assert_eq!(rag.assistant_row().await, None);
    rag.fake.finish("installed", None);
    assert_eq!(rag.module().await["enabled"], true);

    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    assert_error(rag.install().await, StatusCode::CONFLICT, "busy").await;
    assert_error(
        rag.uninstall(json!({"deleteLibrary": false, "deleteModels": false}))
            .await,
        StatusCode::CONFLICT,
        "busy",
    )
    .await;
    // The switch can't be changed while the manager is at work on it.
    let off = rag
        .app
        .call(
            Method::PUT,
            ASSISTANT,
            Some(&rag.dm.cookie),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_error(off, StatusCode::CONFLICT, "busy").await;

    // A manager that answers `busy` itself is busy too, and nothing changes.
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    *rag.fake.busy.lock().unwrap() = true;
    assert_error(rag.uninstall_assistant(false).await, StatusCode::CONFLICT, "busy").await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
}

#[tokio::test]
async fn uninstall_assistant_with_cloud_on_keeps_the_assistant_on() {
    let rag = setup(false).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    cloud_on(&rag).await;
    rag.app.state.chat.set_managed_installed(true);
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::Cloud);

    let removing = rag.uninstall_assistant(true).await;
    assert_eq!(removing.status(), StatusCode::OK);
    assert_eq!(body_json(removing).await["state"], "uninstalling");
    let uninstalls = rag.fake.calls_to(Method::POST, "/modules/assistant/uninstall");
    assert_eq!(
        uninstalls[0].body,
        Some(json!({"deleteLibrary": false, "deleteModels": true}))
    );
    assert_eq!(rag.assistant_row().await.as_deref(), Some("uninstalling"));
    // The cloud model is on, so the Assistant stays on the cloud while the manager works.
    assert_eq!(rag.source(), ActiveSource::Cloud);
    rag.fake.finish_for("assistant", "not_installed", None);
    assert_eq!(rag.installer().await["state"], "notInstalled");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert!(!rag.app.state.chat.managed_installed());
    assert_eq!(rag.source(), ActiveSource::Cloud);

    // Turning the cloud off now leaves no model: the removed local one never comes back.
    rag.set_row_of("assistant_cloud", "not_installed").await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::None);
    assert!(!rag.app.state.chat.available());
}

async fn chat_available(rag: &Setup) -> bool {
    let status = body_json(rag.app.get_as("/api/v1/chat/status", &rag.dm.cookie).await).await;
    status["available"] == true
}

#[tokio::test]
async fn a_failed_install_with_the_cloud_on_keeps_the_assistant_on_and_shows_the_failure() {
    let rag = setup(false).await;
    cloud_on(&rag).await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    // Nothing is switched on yet: the cloud alone needs the master switch.
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(!rag.app.state.chat.available());
    rag.set_row_of("assistant", "installed").await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::Cloud);
    // The Assistant is on (the cloud powers it) as the install starts.
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    // During the job the cloud still answers; the local model is never chosen.
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installing"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(chat_available(&rag).await);
    rag.fake.finish_for(
        "assistant",
        "failed",
        Some(json!({"code": "language_model_failed", "step": "language_model", "detail": ["no space"]})),
    );
    let view = rag.installer().await;
    assert_eq!(view["state"], "failed");
    assert_eq!(view["job"]["state"], "failed");
    assert_eq!(view["job"]["error"]["code"], "languageModelFailed");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(chat_available(&rag).await);
    // The card's data still carries the job and its error.
    let module = body_json(rag.app.get_as(ASSISTANT, &rag.dm.cookie).await).await;
    assert_eq!(module["enabled"], true);
    assert_eq!(module["provider"], "cloud");
}

#[tokio::test]
async fn a_failed_uninstall_with_the_cloud_on_keeps_the_assistant_on_and_shows_the_failure() {
    let rag = setup(false).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    cloud_on(&rag).await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert_eq!(rag.uninstall_assistant(false).await.status(), StatusCode::OK);
    assert_eq!(rag.assistant_row().await.as_deref(), Some("uninstalling"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(chat_available(&rag).await);
    assert!(rag.app.state.chat.managed_installed());
    // The uninstall failed and the model server still runs.
    rag.fake.finish_for(
        "assistant",
        "installed",
        Some(json!({"code": "ollama_network", "step": "stop"})),
    );
    let view = rag.installer().await;
    assert_eq!(view["state"], "installed");
    assert_eq!(view["job"]["state"], "failed");
    assert_eq!(view["job"]["action"], "uninstall");
    assert!(view["job"]["error"].is_object(), "{view}");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(chat_available(&rag).await);
    // The model server is still set up, so removing the cloud key finds the local model.
    assert!(rag.app.state.chat.managed_installed());
    rag.set_row_of("assistant_cloud", "not_installed").await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::LocalManaged);
}

/// The Assistant is off: its row says so, and the cloud model is on.
async fn off_with_the_cloud_on(rag: &Setup) {
    cloud_on(rag).await;
    rag.set_row_of("assistant", "not_installed").await;
    loreforge_server::chat::module::refresh(&rag.app.state).await;
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(!chat_available(rag).await);
}

#[tokio::test]
async fn an_install_started_while_the_assistant_is_off_keeps_it_off_until_it_works() {
    let rag = setup(false).await;
    off_with_the_cloud_on(&rag).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    // No chat reaches the cloud during the pull (the model is set up, the chat is off).
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installing"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(!chat_available(&rag).await);
    let module = body_json(rag.app.get_as(ASSISTANT, &rag.dm.cookie).await).await;
    assert_eq!(module["enabled"], false);
    // It fails: still off.
    rag.fake.finish_for(
        "assistant",
        "failed",
        Some(json!({"code": "language_model_failed", "step": "language_model"})),
    );
    assert_eq!(rag.installer().await["job"]["state"], "failed");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("failed"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(!chat_available(&rag).await);
}

#[tokio::test]
async fn an_install_that_works_switches_an_assistant_that_was_off_on() {
    let rag = setup(false).await;
    off_with_the_cloud_on(&rag).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    assert!(!chat_available(&rag).await);
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    // The cloud is on and the DM's choice beats the local model.
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(chat_available(&rag).await);
}

#[tokio::test]
async fn an_uninstall_started_while_the_assistant_is_off_leaves_it_off() {
    let rag = setup(false).await;
    off_with_the_cloud_on(&rag).await;
    assert_eq!(rag.uninstall_assistant(false).await.status(), StatusCode::OK);
    assert_eq!(rag.assistant_row().await.as_deref(), Some("uninstalling"));
    assert!(!chat_available(&rag).await);
    rag.fake.finish_for("assistant", "not_installed", None);
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("not_installed"));
    assert_eq!(rag.source(), ActiveSource::Cloud);
    assert!(!chat_available(&rag).await);
}

#[tokio::test]
async fn uninstall_without_the_cloud_switches_the_assistant_off() {
    let rag = setup(false).await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    assert_eq!(rag.source(), ActiveSource::LocalManaged);
    assert_eq!(rag.uninstall_assistant(false).await.status(), StatusCode::OK);
    rag.fake.finish_for("assistant", "not_installed", None);
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("not_installed"));
    assert_eq!(rag.source(), ActiveSource::None);
}

#[tokio::test]
async fn uninstall_with_sourcebooks_keeps_ollama() {
    let rag = setup(false).await;
    rag.set_row("installed").await;
    rag.set_row_of("assistant", "installed").await;
    *rag.fake.components.lock().unwrap() = ollama("ollama/ollama:0.40.17", false, &["sourcebooks"]);
    // Uninstalling the Assistant leaves the model server to Sourcebooks: the manager says so.
    assert_eq!(rag.uninstall_assistant(true).await.status(), StatusCode::OK);
    let mut done = assistant_status("not_installed", Some(job("assistant", "uninstall")));
    done["job"]["state"] = json!("succeeded");
    done["job"]["finishedAt"] = json!(1_700_000_600_000_u64);
    done["job"]["steps"] = json!([
        {"name": "stop", "state": "done"},
        {"name": "models", "state": "skipped", "note": "shared"},
        {"name": "images", "state": "skipped", "note": "image_kept"},
    ]);
    rag.fake.set_for("assistant", done);
    let view = rag.installer().await;
    assert_eq!(view["job"]["steps"][1]["note"], "shared");
    assert_eq!(view["job"]["steps"][2]["note"], "imageKept");
    assert_eq!(
        view["components"],
        json!([{
            "key": "ollama", "present": true, "running": true, "image": "ollama/ollama:0.40.17",
            "outdated": false, "gpu": true, "onGateway": true, "usedBy": ["sourcebooks"],
        }])
    );
    assert_eq!(rag.assistant_row().await.as_deref(), Some("not_installed"));
    // Sourcebooks stays installed and on.
    assert_eq!(rag.module().await["enabled"], true);
}

#[tokio::test]
async fn adopted_old_ollama_reports_outdated() {
    let rag = setup(false).await;
    *rag.fake.components.lock().unwrap() = ollama("ollama/ollama:0.5.4", true, &["sourcebooks"]);
    let check = rag
        .app
        .get_as(&format!("{ASSISTANT}/install-check"), &rag.dm.cookie)
        .await;
    let check = body_json(check).await;
    assert_eq!(check["components"][0]["key"], "ollama");
    assert_eq!(check["components"][0]["outdated"], true);
    assert_eq!(check["components"][0]["image"], "ollama/ollama:0.5.4");
    assert_eq!(check["components"][0]["usedBy"], json!(["sourcebooks"]));

    // The install stops at its first step, and says why.
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    rag.fake.finish_for(
        "assistant",
        "failed",
        Some(json!({"code": "ollama_outdated", "step": "check", "detail": ["rag-ollama runs 0.5.4"]})),
    );
    let view = rag.installer().await;
    assert_eq!(view["job"]["error"]["code"], "ollamaOutdated");
    assert_eq!(view["job"]["error"]["step"], "check");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("failed"));
    rag.fake.finish_for(
        "assistant",
        "failed",
        Some(json!({"code": "ollama_network", "step": "check"})),
    );
    assert_eq!(rag.installer().await["job"]["error"]["code"], "ollamaNetwork");
}

#[tokio::test]
async fn hand_set_ollama_url_wins_over_a_managed_install() {
    let rag = setup_with(false, &[("OLLAMA_URL", "http://127.0.0.1:9")]).await;
    assert_eq!(rag.source(), ActiveSource::LocalEnv);
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    rag.fake.finish_for("assistant", "installed", None);
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert!(rag.app.state.chat.managed_installed());
    // The hand-set server still answers.
    assert_eq!(rag.source(), ActiveSource::LocalEnv);
    let module = body_json(rag.app.get_as(ASSISTANT, &rag.dm.cookie).await).await;
    assert_eq!(module["local"]["source"], "env");
    assert_eq!(module["local"]["host"], "127.0.0.1:9");
}

#[tokio::test]
async fn forgotten_job_is_judged_by_docker() {
    let rag = setup(false).await;
    rag.set_row_of("assistant", "installing").await;
    rag.fake.set_for("assistant", assistant_status("installed", None));
    assert_eq!(rag.installer().await["state"], "installed");
    assert_eq!(rag.assistant_row().await.as_deref(), Some("installed"));
    assert_eq!(rag.source(), ActiveSource::LocalManaged);

    rag.set_row_of("assistant", "uninstalling").await;
    rag.fake.set_for("assistant", assistant_status("failed", None));
    rag.installer().await;
    assert_eq!(rag.assistant_row().await.as_deref(), Some("failed"));
    assert_eq!(rag.source(), ActiveSource::None);
}

/// Waits until `check` holds.
async fn eventually<F: Fn() -> Fut, Fut: std::future::Future<Output = bool>>(what: &str, check: F) {
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        while !check().await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(found.is_ok(), "{what}");
}

#[tokio::test]
async fn follower_settles_both_rows_after_restart() {
    let rag = setup(false).await;
    rag.app
        .state
        .rag
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    // The server stopped during two jobs; the manager has ended both.
    rag.set_row("installing").await;
    rag.set_row_of("assistant", "uninstalling").await;
    rag.fake.set(status("installed", true, None));
    rag.fake
        .set_for("assistant", assistant_status("not_installed", None));
    loreforge_server::rag::installer::follow(&rag.app.state);
    eventually("both rows settle", || async {
        rag.row().await.as_deref() == Some("installed")
            && rag.assistant_row().await.as_deref() == Some("not_installed")
    })
    .await;
}

#[tokio::test]
async fn startup_asks_the_manager_whether_the_assistant_is_set_up() {
    let rag = setup(false).await;
    rag.app
        .state
        .rag
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    // An install from an earlier run: the row is on, and nothing is known until the manager says.
    rag.set_row_of("assistant", "installed").await;
    rag.fake.set_for("assistant", assistant_status("installed", None));
    assert!(!rag.app.state.chat.managed_installed());
    assert_eq!(rag.source(), ActiveSource::None);
    loreforge_server::rag::installer::follow(&rag.app.state);
    eventually("the chat uses the managed server", || async {
        rag.source() == ActiveSource::LocalManaged
    })
    .await;
    assert!(rag.app.state.chat.managed_installed());
}

#[tokio::test]
async fn install_sends_no_token_for_the_assistant() {
    // Set up by hand, Sourcebooks hands over its token; the Assistant never does.
    let rag = setup(true).await;
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    rag.fake.finish("installed", None);
    rag.module().await;
    assert_eq!(rag.install_assistant().await.status(), StatusCode::OK);
    let sent = rag.fake.calls_to(Method::POST, "/install");
    assert_eq!(sent[0].body, Some(json!({"token": RAG_TOKEN})));
    assert_eq!(sent[1].body, Some(json!({})));
    assert!(!format!("{:?}", sent[1]).contains(RAG_TOKEN));
}

#[tokio::test]
async fn unknown_module_from_an_old_manager_maps_to_a_rebuild_hint() {
    let rag = setup(false).await;
    *rag.fake.unknown.lock().unwrap() = Some("assistant".to_owned());
    for response in [
        rag.install_assistant().await,
        rag.uninstall_assistant(false).await,
        rag.app
            .get_as(&format!("{ASSISTANT}/install-check"), &rag.dm.cookie)
            .await,
    ] {
        let status = response.status();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], "unavailable");
        assert!(
            body["error"]["message"].as_str().unwrap().contains("too old"),
            "{body}"
        );
    }
    assert_eq!(rag.assistant_row().await, None);
    // Looking at it just says the manager can't be read.
    assert_eq!(rag.installer().await, json!({"reachable": false}));
}

#[tokio::test]
async fn sourcebooks_uninstall_warns_when_the_assistant_url_is_the_managed_alias() {
    // `OLLAMA_URL` set by hand to the managed alias: no marker holds the model server, so the
    // Sourcebooks dialog must know the Assistant's host to warn.
    let rag = setup_with(false, &[("OLLAMA_URL", "http://ollama:11434")]).await;
    let module = body_json(rag.app.get_as(ASSISTANT, &rag.dm.cookie).await).await;
    assert_eq!(module["local"]["source"], "env");
    assert_eq!(module["local"]["host"], "ollama:11434");
}

#[tokio::test]
async fn only_a_dm_s_own_session_uses_the_assistant_installer() {
    let rag = setup(false).await;
    let player = rag.player.id.to_string();
    for cookie in [None, Some(rag.player.cookie.as_str())] {
        let (status, code) = if cookie.is_some() {
            (StatusCode::FORBIDDEN, "forbidden")
        } else {
            (StatusCode::UNAUTHORIZED, "unauthenticated")
        };
        for path in ["installer", "install-check"] {
            let response = rag
                .app
                .call(Method::GET, &format!("{ASSISTANT}/{path}"), cookie, None)
                .await;
            assert_error(response, status, code).await;
        }
        let install = rag
            .app
            .call(Method::POST, &format!("{ASSISTANT}/install"), cookie, None)
            .await;
        assert_error(install, status, code).await;
        let remove = rag
            .app
            .call(
                Method::POST,
                &format!("{ASSISTANT}/uninstall"),
                cookie,
                Some(json!({"deleteModels": true})),
            )
            .await;
        assert_error(remove, status, code).await;
    }
    for path in ["installer", "install-check"] {
        let response = rag
            .app
            .call_viewing_as(
                Method::GET,
                &format!("{ASSISTANT}/{path}"),
                Some(&rag.dm.cookie),
                &player,
                None,
            )
            .await;
        assert_error(response, StatusCode::FORBIDDEN, "forbidden").await;
    }
    for (path, body) in [
        ("install", None),
        ("uninstall", Some(json!({"deleteModels": true}))),
    ] {
        let response = rag
            .app
            .call_viewing_as(
                Method::POST,
                &format!("{ASSISTANT}/{path}"),
                Some(&rag.dm.cookie),
                &player,
                body,
            )
            .await;
        assert_error(response, StatusCode::FORBIDDEN, "view_as_read_only").await;
    }
    // An uninstall says what to delete.
    for bad in [json!({}), json!({"deleteModels": true, "deleteLibrary": true})] {
        assert_eq!(
            rag.app
                .post(&format!("{ASSISTANT}/uninstall"), Some(&rag.dm.cookie), bad)
                .await
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    assert!(rag.fake.calls().is_empty(), "{:?}", rag.fake.calls());
    assert_eq!(rag.assistant_row().await, None);
}

#[tokio::test]
async fn without_a_module_manager_the_assistant_installer_is_unavailable() {
    let app = TestApp::new().await;
    let dm = app.setup_dm("gamemaster").await;
    for path in ["installer", "install-check"] {
        let response = app.get_as(&format!("{ASSISTANT}/{path}"), &dm.cookie).await;
        assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    }
    let install = app
        .call(
            Method::POST,
            &format!("{ASSISTANT}/install"),
            Some(&dm.cookie),
            None,
        )
        .await;
    assert_error(install, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
}

#[tokio::test]
async fn a_hand_set_url_stops_the_follower_asking_about_the_model_server() {
    let rag = setup_with(false, &[("OLLAMA_URL", "http://127.0.0.1:9")]).await;
    rag.app
        .state
        .rag
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    // An earlier install: the row is on and the manager has not been asked yet. A hand-set URL
    // wins in the chat whatever the manager says, so nothing needs asking.
    rag.set_row_of("assistant", "installed").await;
    loreforge_server::rag::installer::follow(&rag.app.state);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(rag.fake.calls_to(Method::GET, "/modules/assistant").is_empty());
    assert_eq!(rag.source(), ActiveSource::LocalEnv);
}

#[tokio::test]
async fn an_unanswered_assistant_probe_does_not_delay_the_sourcebooks_row() {
    let rag = setup(false).await;
    rag.app
        .state
        .rag
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    // The Assistant's row is on and the manager can't answer about it; Sourcebooks' job runs.
    rag.set_row_of("assistant", "installed").await;
    *rag.fake.unknown.lock().unwrap() = Some("assistant".to_owned());
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    loreforge_server::rag::installer::follow(&rag.app.state);
    // Long enough for a backoff, which doubles each failed pass, to have grown past the check.
    tokio::time::sleep(Duration::from_millis(1700)).await;
    assert_eq!(rag.row().await.as_deref(), Some("installing"));
    rag.fake.finish("installed", None);
    let started = std::time::Instant::now();
    eventually("the Sourcebooks row settles", || async {
        rag.row().await.as_deref() == Some("installed")
    })
    .await;
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "{:?}",
        started.elapsed()
    );
}

/// The fake manager's answers to the passive question about the Assistant's model server.
fn probes(rag: &Setup) -> usize {
    rag.fake.calls_to(Method::GET, "/modules/assistant").len()
}

#[tokio::test]
async fn an_unanswered_probe_with_no_job_is_asked_less_and_less_often() {
    let rag = setup(false).await;
    rag.app
        .state
        .rag
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(20));
    rag.set_row_of("assistant", "installed").await;
    *rag.fake.unknown.lock().unwrap() = Some("assistant".to_owned());
    loreforge_server::rag::installer::follow(&rag.app.state);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    // Asked every 20 ms it would be about 75 times; doubling from 20 ms it is about 7.
    let asked = probes(&rag);
    assert!((2..=12).contains(&asked), "{asked}");
}

#[tokio::test]
async fn a_job_started_in_a_probe_pause_is_followed_at_once() {
    let rag = setup(false).await;
    rag.app
        .state
        .rag
        .installer()
        .unwrap()
        .set_follow_interval(Duration::from_millis(300));
    rag.set_row_of("assistant", "installed").await;
    *rag.fake.unknown.lock().unwrap() = Some("assistant".to_owned());
    loreforge_server::rag::installer::follow(&rag.app.state);
    // Asked at 0, 300 and 900 ms; the next ask is 1200 ms after the third.
    eventually("the third probe", || async { probes(&rag) >= 3 }).await;
    assert_eq!(rag.install().await.status(), StatusCode::OK);
    let started = std::time::Instant::now();
    rag.fake.finish("installed", None);
    eventually("the Sourcebooks row settles", || async {
        rag.row().await.as_deref() == Some("installed")
    })
    .await;
    assert!(
        started.elapsed() < Duration::from_millis(700),
        "{:?}",
        started.elapsed()
    );
}
