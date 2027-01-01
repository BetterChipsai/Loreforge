//! A fake module manager for the one-click install tests (ADR-153, ADR-155, ADR-163): it speaks
//! the manager's API (`crates/modman/src/api.rs`) and records every request it gets. A server
//! under test points at it with `MODMAN_URL`; [`setup`] builds that world.

// The fake manager is an axum app of its own, outside the INV-2 plumbing the bans guard.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use loreforge_server::repo::modules;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::{Actor, TestApp, body_json};

pub const MANAGER_TOKEN: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
pub const MODULE: &str = "/api/v1/admin/modules/sourcebooks";
pub const ASSISTANT: &str = "/api/v1/admin/modules/assistant";
pub const RAG_TOKEN: &str = "fixture-token-0123456789abcdef-0123456789";

// ---- the fake manager ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Call {
    pub method: Method,
    pub path: String,
    pub bearer: Option<String>,
    pub body: Option<Value>,
}

pub struct Fake {
    pub calls: Mutex<Vec<Call>>,
    /// What the manager shows of each module, by key.
    pub statuses: Mutex<HashMap<String, Value>>,
    /// Answer install and uninstall with 409 `busy`.
    pub busy: Mutex<bool>,
    /// Answer every request about this module with 503 `docker_unavailable`.
    pub silent: Mutex<Option<String>>,
    /// The shared model server, as the Assistant's and Sourcebooks' status and preflight show it.
    pub components: Mutex<Value>,
    /// The version whose module list it has: the running one unless a test changes it
    /// (`Some(None)`: it has none yet). `None` answers as a manager from before ADR-163, which has
    /// no such endpoint.
    pub list: Mutex<Option<Option<String>>>,
    /// The modules the next list it is handed brings, with their versions.
    pub brings: Mutex<Vec<(String, String)>>,
    /// Refuse a module list that is handed over, with this error.
    pub refuses_list: Mutex<Option<(StatusCode, &'static str)>>,
    /// Holds the next status request about a module until released (see [`Fake::hold_next_status`]).
    gate: Mutex<Option<(String, Arc<Gate>)>>,
}

/// One held status request: it says when it has its answer and waits to be let go.
pub struct Gate {
    pub entered: tokio::sync::Notify,
    pub release: tokio::sync::Notify,
}

impl Fake {
    pub fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            statuses: Mutex::new(HashMap::from([
                ("sourcebooks".to_owned(), status("not_installed", false, None)),
                ("assistant".to_owned(), assistant_status("not_installed", None)),
            ])),
            busy: Mutex::new(false),
            silent: Mutex::new(None),
            components: Mutex::new(json!([])),
            list: Mutex::new(Some(Some(loreforge_server::version::current().to_owned()))),
            brings: Mutex::new(Vec::new()),
            refuses_list: Mutex::new(None),
            gate: Mutex::new(None),
        }
    }

    /// The next status request about `key` takes its answer as it is now, then waits for
    /// `release`; `entered` fires when it waits. Later requests aren't held.
    pub fn hold_next_status(&self, key: &str) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        });
        *self.gate.lock().unwrap() = Some((key.to_owned(), gate.clone()));
        gate
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    pub fn calls_to(&self, method: Method, suffix: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| call.method == method && call.path.ends_with(suffix))
            .collect()
    }

    pub fn set(&self, status: Value) {
        self.set_for("sourcebooks", status);
    }

    pub fn set_for(&self, key: &str, status: Value) {
        self.statuses.lock().unwrap().insert(key.to_owned(), status);
    }

    /// `None` for a module it doesn't know.
    pub fn status_of(&self, key: &str) -> Option<Value> {
        let mut status = self.statuses.lock().unwrap().get(key).cloned()?;
        if uses_model_server(key) {
            status["components"] = self.components.lock().unwrap().clone();
        }
        Some(status)
    }

    /// Changes what it says of a listed module's versions.
    pub fn set_listed(&self, key: &str, name: &str, value: Value) {
        self.statuses.lock().unwrap().get_mut(key).unwrap()["listed"][name] = value;
    }

    /// Ends the running job.
    pub fn finish(&self, module_state: &str, error: Option<Value>) {
        self.finish_for("sourcebooks", module_state, error);
    }

    pub fn finish_for(&self, key: &str, module_state: &str, error: Option<Value>) {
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
        match module_state {
            "not_installed" => status["listed"]["installedVersion"] = json!(null),
            "installed" | "starting" if status["listed"]["installedVersion"].is_null() => {
                status["listed"]["installedVersion"] = status["listed"]["listedVersion"].clone();
            }
            _ => {}
        }
    }
}

/// The modules that need the shared model server.
fn uses_model_server(key: &str) -> bool {
    matches!(key, "assistant" | "sourcebooks")
}

pub fn job(key: &str, action: &str) -> Value {
    let steps: &[&str] = if action == "uninstall" {
        &["stop", "library", "models", "images"]
    } else if uses_model_server(key) {
        &["check", "pull", "create", "models", "language_model", "start"]
    } else {
        &["check", "pull", "create", "models", "start"]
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

/// Sourcebooks in `state`.
pub fn status(state: &str, library: bool, job: Option<Value>) -> Value {
    let installed = (state != "not_installed").then_some("1.0.0");
    let mut status = listed_status("sourcebooks", state, installed, "1.0.0");
    status["library"]["present"] = json!(library);
    status["models"]["present"] = json!(false);
    status["job"] = json!(job);
    status
}

/// The Assistant's model server in `state`, with its models there.
pub fn assistant_status(state: &str, job: Option<Value>) -> Value {
    let installed = (state != "not_installed").then_some("1.0.0");
    let mut status = listed_status("assistant", state, installed, "1.0.0");
    status["library"]["present"] = json!(false);
    status["models"]["present"] = json!(true);
    status["job"] = json!(job);
    status
}

/// A module a release lists, which is in `state` with `installed`.
pub fn listed_status(key: &str, state: &str, installed: Option<&str>, listed: &str) -> Value {
    json!({
        "key": key,
        "state": state,
        "containers": [],
        "library": {"present": installed.is_some(), "hostFolder": false},
        "models": {"present": installed.is_some(), "hostFolder": false},
        "components": [],
        "listed": {
            "installedVersion": installed,
            "listedVersion": listed,
            "updateAvailable": installed.is_some_and(|installed| installed != listed),
            "trial": false,
            "connected": installed.is_some(),
        },
    })
}

/// The shared model server as the manager's status shows it.
pub fn ollama(used_by: &[&str]) -> Value {
    json!([{"key": "ollama", "present": true, "running": true, "gpu": true, "usedBy": used_by}])
}

pub fn refused(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error": {"code": code, "message": "no"}}))).into_response()
}

pub fn record(fake: &Fake, method: Method, path: String, headers: &HeaderMap, body: &Bytes) -> bool {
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

pub async fn get_status(
    State(fake): State<Arc<Fake>>,
    Path(key): Path<String>,
    headers: HeaderMap,
) -> Response {
    if !record(
        &fake,
        Method::GET,
        format!("/v1/modules/{key}"),
        &headers,
        &Bytes::new(),
    ) {
        return refused(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if fake.silent.lock().unwrap().as_deref() == Some(key.as_str()) {
        return refused(StatusCode::SERVICE_UNAVAILABLE, "docker_unavailable");
    }
    let Some(answer) = fake.status_of(&key) else {
        return refused(StatusCode::NOT_FOUND, "unknown_module");
    };
    let gate = {
        let mut held = fake.gate.lock().unwrap();
        if held.as_ref().is_some_and(|(held_key, _)| *held_key == key) {
            held.take().map(|(_, gate)| gate)
        } else {
            None
        }
    };
    if let Some(gate) = gate {
        gate.entered.notify_one();
        gate.release.notified().await;
    }
    Json(answer).into_response()
}

pub async fn get_preflight(
    State(fake): State<Arc<Fake>>,
    Path(key): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let query = query.map(|query| format!("?{query}")).unwrap_or_default();
    let path = format!("/v1/modules/{key}/preflight{query}");
    if !record(&fake, Method::GET, path, &headers, &Bytes::new()) {
        return refused(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if fake.silent.lock().unwrap().as_deref() == Some(key.as_str()) {
        return refused(StatusCode::SERVICE_UNAVAILABLE, "docker_unavailable");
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
    if uses_model_server(&key) {
        view["components"] = fake.components.lock().unwrap().clone();
    }
    Json(view).into_response()
}

pub async fn start_job(fake: &Fake, action: &str, key: &str, headers: &HeaderMap, body: &Bytes) -> Response {
    let path = format!("/v1/modules/{key}/{action}");
    if !record(fake, Method::POST, path, headers, body) {
        return refused(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if *fake.busy.lock().unwrap() {
        return refused(StatusCode::CONFLICT, "busy");
    }
    if fake.silent.lock().unwrap().as_deref() == Some(key) {
        return refused(StatusCode::SERVICE_UNAVAILABLE, "docker_unavailable");
    }
    let Some(mut now) = fake.status_of(key) else {
        return refused(StatusCode::NOT_FOUND, "unknown_module");
    };
    let job = job(key, action);
    let state = match action {
        "install" => "installing",
        "update" => "updating",
        _ => "uninstalling",
    };
    now["state"] = json!(state);
    now["job"] = job.clone();
    fake.set_for(key, now);
    (StatusCode::ACCEPTED, Json(job)).into_response()
}

pub async fn get_release(State(fake): State<Arc<Fake>>, headers: HeaderMap) -> Response {
    if !record(
        &fake,
        Method::GET,
        "/v1/release".to_owned(),
        &headers,
        &Bytes::new(),
    ) {
        return refused(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    match &*fake.list.lock().unwrap() {
        None => refused(StatusCode::NOT_FOUND, "not_found"),
        Some(None) => Json(json!({"release": null})).into_response(),
        Some(Some(version)) => {
            Json(json!({"release": {"version": version, "publishedAt": 1, "modules": []}})).into_response()
        }
    }
}

pub async fn put_release(State(fake): State<Arc<Fake>>, headers: HeaderMap, body: Bytes) -> Response {
    if !record(&fake, Method::PUT, "/v1/release".to_owned(), &headers, &body) {
        return refused(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if fake.list.lock().unwrap().is_none() {
        return refused(StatusCode::NOT_FOUND, "not_found");
    }
    if let Some((status, code)) = *fake.refuses_list.lock().unwrap() {
        return refused(status, code);
    }
    let body: Value = serde_json::from_slice(&body).unwrap();
    let manifest: Value = serde_json::from_str(body["manifest"].as_str().unwrap()).unwrap();
    let version = manifest["version"].as_str().unwrap().to_owned();
    *fake.list.lock().unwrap() = Some(Some(version.clone()));
    for (key, listed) in fake.brings.lock().unwrap().drain(..) {
        let now = fake.status_of(&key);
        let installed = now
            .as_ref()
            .and_then(|now| now["listed"]["installedVersion"].as_str());
        let state = if installed.is_some() {
            "installed"
        } else {
            "not_installed"
        };
        fake.set_for(&key, listed_status(&key, state, installed, &listed));
    }
    Json(json!({"release": {"version": version, "publishedAt": 1, "modules": []}})).into_response()
}

pub async fn post_update(
    State(fake): State<Arc<Fake>>,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    start_job(&fake, "update", &key, &headers, &body).await
}

pub async fn post_install(
    State(fake): State<Arc<Fake>>,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    start_job(&fake, "install", &key, &headers, &body).await
}

pub async fn post_uninstall(
    State(fake): State<Arc<Fake>>,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    start_job(&fake, "uninstall", &key, &headers, &body).await
}

pub async fn start(fake: Arc<Fake>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new()
        .route("/v1/modules/{key}", get(get_status))
        .route("/v1/modules/{key}/preflight", get(get_preflight))
        .route("/v1/modules/{key}/install", post(post_install))
        .route("/v1/modules/{key}/uninstall", post(post_uninstall))
        .route("/v1/modules/{key}/update", post(post_update))
        .route("/v1/release", get(get_release).put(put_release))
        .with_state(fake);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

pub struct Setup {
    pub app: TestApp,
    pub dm: Actor,
    pub player: Actor,
    pub fake: Arc<Fake>,
    /// Holds the manager's token file.
    pub auth: TempDir,
}

impl Setup {
    pub fn token_file(&self) -> PathBuf {
        self.auth.path().join("token")
    }

    pub async fn row(&self) -> Option<String> {
        modules::find_state(&self.app.db.reader, "sourcebooks")
            .await
            .unwrap()
    }

    pub async fn set_row(&self, state: &str) {
        let mut conn = self.app.db.write().await.unwrap();
        modules::set_state(&mut conn, "sourcebooks", state, 1)
            .await
            .unwrap();
        conn.commit().await.unwrap();
    }

    pub async fn assistant_row(&self) -> Option<String> {
        modules::find_state(&self.app.db.reader, "assistant")
            .await
            .unwrap()
    }

    pub async fn set_row_of(&self, key: &str, state: &str) {
        let mut conn = self.app.db.write().await.unwrap();
        modules::set_state(&mut conn, key, state, 1).await.unwrap();
        conn.commit().await.unwrap();
    }

    /// What the card of `key` shows of its install; its row is settled on the way.
    pub async fn installer_of(&self, key: &str) -> Value {
        let path = format!("/api/v1/admin/modules/{key}/installer");
        let response = self.app.get_as(&path, &self.dm.cookie).await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    }

    /// [`Setup::installer_of`] the Assistant.
    pub async fn installer(&self) -> Value {
        self.installer_of("assistant").await
    }

    /// The check before an install or update of `key`.
    pub async fn check_of(&self, key: &str) -> Value {
        let path = format!("/api/v1/admin/modules/{key}/install-check");
        let response = self
            .app
            .call(Method::POST, &path, Some(&self.dm.cookie), None)
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    }

    pub async fn install_assistant(&self) -> axum::response::Response<axum::body::Body> {
        self.app
            .call(
                Method::POST,
                &format!("{ASSISTANT}/install"),
                Some(&self.dm.cookie),
                None,
            )
            .await
    }

    pub async fn uninstall_assistant(
        &self,
        delete_models: bool,
    ) -> axum::response::Response<axum::body::Body> {
        self.app
            .post(
                &format!("{ASSISTANT}/uninstall"),
                Some(&self.dm.cookie),
                json!({"deleteLibrary": false, "deleteModels": delete_models}),
            )
            .await
    }

    pub fn source(&self) -> loreforge_server::chat::ActiveSource {
        self.app.state.chat.active().source
    }

    /// Sourcebooks' switch.
    pub async fn module(&self) -> Value {
        let response = self.app.get_as(MODULE, &self.dm.cookie).await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    }

    pub async fn install(&self) -> axum::response::Response<axum::body::Body> {
        self.app
            .call(
                Method::POST,
                &format!("{MODULE}/install"),
                Some(&self.dm.cookie),
                None,
            )
            .await
    }

    pub async fn uninstall(&self, body: Value) -> axum::response::Response<axum::body::Body> {
        self.app
            .post(&format!("{MODULE}/uninstall"), Some(&self.dm.cookie), body)
            .await
    }
}

/// A server whose module manager is the fake; with `manual`, `RAG_URL` and `RAG_TOKEN` are set by
/// hand too.
pub async fn setup(manual: bool) -> Setup {
    setup_with(manual, &[]).await
}

/// As [`setup`], with more environment (the Assistant's `OLLAMA_URL`).
pub async fn setup_with(manual: bool, more: &[(&str, &str)]) -> Setup {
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

/// Waits until `check` holds.
pub async fn eventually<F: Fn() -> Fut, Fut: std::future::Future<Output = bool>>(what: &str, check: F) {
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        while !check().await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(found.is_ok(), "{what}");
}

/// The fake manager's answers to the passive question about the Assistant's model server.
pub fn probes(rag: &Setup) -> usize {
    rag.fake.calls_to(Method::GET, "/modules/assistant").len()
}
