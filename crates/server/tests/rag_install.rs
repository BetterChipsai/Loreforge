//! Sourcebooks' one-click install (ADR-153) against a fake module manager that speaks the manager's
//! API (`crates/modman/src/api.rs`) and records every request it gets.

#![cfg(feature = "rag")]
// The fake manager is an axum app of its own, outside the INV-2 plumbing the bans guard.
#![allow(clippy::unwrap_used, clippy::disallowed_methods, clippy::disallowed_types)]

mod common;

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
    status: Mutex<Value>,
    /// Answer install and uninstall with 409 `busy`.
    busy: Mutex<bool>,
}

impl Fake {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            status: Mutex::new(status("not_installed", false, None)),
            busy: Mutex::new(false),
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
        *self.status.lock().unwrap() = status;
    }

    /// Ends the running job.
    fn finish(&self, module_state: &str, error: Option<Value>) {
        let mut status = self.status.lock().unwrap();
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

fn job(action: &str) -> Value {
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
        "module": "sourcebooks",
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
    Json(fake.status.lock().unwrap().clone()).into_response()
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
    Json(json!({
        "key": "sourcebooks",
        "dockerVersion": "27.3.1",
        "gpu": true,
        "freeBytes": 120_000_000_000_u64,
        "neededBytes": 40_000_000_000_u64,
        "enoughSpace": true,
        "existing": {"containers": false, "image": true, "library": true, "models": false},
    }))
    .into_response()
}

async fn start_job(fake: &Fake, action: &str, key: &str, headers: &HeaderMap, body: &Bytes) -> Response {
    let path = format!("/v1/modules/{key}/{action}");
    if !record(fake, Method::POST, path, headers, body) {
        return refused(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if *fake.busy.lock().unwrap() {
        return refused(StatusCode::CONFLICT, "busy");
    }
    let job = job(action);
    let state = if action == "install" {
        "installing"
    } else {
        "uninstalling"
    };
    fake.set(status(state, true, Some(job.clone())));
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
