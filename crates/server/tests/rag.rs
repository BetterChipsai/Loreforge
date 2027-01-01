//! The Sourcebooks gateway (feature `rag`) against a fake RAG service that serves the contract's
//! fixtures (`modules/dnd-rag/contract/`) and records every request it gets.

#![cfg(feature = "rag")]
// The fake service is an axum app of its own, outside the INV-2 plumbing the bans guard.
#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

mod common;

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use common::{Actor, ORIGIN, TestApp, assert_error, body_bytes, body_json};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tower::ServiceExt;
use uuid::Uuid;

const TOKEN: &str = "fixture-token-0123456789abcdef-0123456789";
const ENTITY: &str = "example-bestiary-a34e3167-creature-ash-wyrmling-p12";
const BOOK: &str = "example-bestiary-a34e3167";
const JOB: &str = "3f2a9c1b7d4e";
/// Loreforge's own policy for every non-HTML response.
const API_CSP: &str = "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../modules/dnd-rag/contract")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|err| panic!("reading {}: {err}", path.display()))
}

fn fixture_json(name: &str) -> Value {
    serde_json::from_slice(&fixture(name)).unwrap()
}

// ---- the fake service ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Call {
    method: Method,
    path: String,
    query: Option<String>,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
}

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<Call>>,
    /// Answer every request with 401.
    unauthorized: Mutex<bool>,
    /// Answer every request with broken JSON.
    malformed: Mutex<bool>,
    /// The contract version every answer names, if any.
    contract: Mutex<Option<&'static str>>,
    /// Hold chat answers until notified.
    hold_chat: Mutex<Option<Arc<Notify>>>,
    /// Chat requests the fake has answered.
    chats_answered: Mutex<usize>,
    /// How a book upload stalls, if it does.
    stall_upload: Mutex<Option<Stall>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stall {
    /// Never reads the body, and never answers.
    BeforeBody,
    /// Reads the whole body, then never answers.
    AfterBody,
}

impl Fake {
    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }

    fn calls_to(&self, path_prefix: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| call.path.starts_with(path_prefix))
            .collect()
    }
}

fn json_response(status: StatusCode, body: Vec<u8>) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
            // Headers the gateway must never pass on.
            (
                HeaderName::from_static("x-upstream-secret"),
                HeaderValue::from_static("hush"),
            ),
            (header::SET_COOKIE, HeaderValue::from_static("upstream=1")),
        ],
        body,
    )
        .into_response()
}

fn file_response(content_type: &'static str, body: Vec<u8>) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(content_type)),
            (
                HeaderName::from_static("x-upstream-secret"),
                HeaderValue::from_static("hush"),
            ),
            (header::SET_COOKIE, HeaderValue::from_static("upstream=1")),
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("default-src *"),
            ),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*")),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=31536000"),
            ),
        ],
        body,
    )
        .into_response()
}

fn error(status: StatusCode, code: &str) -> Response {
    json_response(
        status,
        serde_json::to_vec(&json!({"error": code, "message": "A fake error."})).unwrap(),
    )
}

async fn serve(State(fake): State<Arc<Fake>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let query = parts.uri.query().map(str::to_owned);
    let record = |body: Option<Vec<u8>>| {
        fake.calls.lock().unwrap().push(Call {
            method: parts.method.clone(),
            path: path.clone(),
            query: query.clone(),
            headers: parts.headers.clone(),
            body,
        });
    };
    let stall = *fake.stall_upload.lock().unwrap();
    if parts.method == Method::PUT && stall == Some(Stall::BeforeBody) {
        // Not a byte of the body is read: the gateway's writes back up.
        record(None);
        std::future::pending::<()>().await;
    }
    let body = axum::body::to_bytes(body, usize::MAX)
        .await
        .ok()
        .map(|bytes| bytes.to_vec());
    record(body.clone());
    if parts.method == Method::PUT && stall == Some(Stall::AfterBody) {
        std::future::pending::<()>().await;
    }

    let bearer = format!("Bearer {TOKEN}");
    if *fake.unauthorized.lock().unwrap()
        || parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            != Some(bearer.as_str())
    {
        return error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if *fake.malformed.lock().unwrap() {
        return json_response(StatusCode::OK, b"{\"query\": \"ash".to_vec());
    }
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let query = query.unwrap_or_default();
    let ok = |name: &str| json_response(StatusCode::OK, fixture(name));
    match (parts.method.as_str(), segments.as_slice()) {
        ("GET", ["api", "status"]) => ok("status.json"),
        ("GET", ["api", "ask"]) => {
            if query.contains("q=ash&") || query.ends_with("q=ash") {
                ok("lookup.disambiguation.json")
            } else if query.contains("grskvel") {
                ok("lookup.not_found.json")
            } else if query.contains("swim") {
                ok("lookup.field.json")
            } else {
                ok("lookup.statblock.json")
            }
        }
        ("GET", ["api", "entities", "missing-entity", ..]) => error(StatusCode::NOT_FOUND, "not_found"),
        ("GET", ["api", "entities", id, "foundry"]) if id.starts_with("spell-") => {
            error(StatusCode::NOT_FOUND, "not_exportable")
        }
        ("GET", ["api", "entities", _]) => ok("entity.json"),
        ("GET", ["api", "entities", _, "source"]) => file_response("image/png", fixture("page.png")),
        ("GET", ["api", "entities", _, "foundry"]) => {
            file_response("application/json", fixture("foundry.entity.json"))
        }
        ("GET", ["api", "books", _, "pages", _]) => file_response("image/png", fixture("page.png")),
        ("GET", ["api", "foundry", "library.zip"]) => {
            file_response("application/zip", fixture("foundry-library.zip"))
        }
        ("POST", ["api", "chat"]) => {
            let request: Value = serde_json::from_slice(&body.unwrap_or_default()).unwrap_or_default();
            let hold = fake.hold_chat.lock().unwrap().clone();
            if let Some(hold) = hold {
                hold.notified().await;
            }
            let message = request["message"].as_str().unwrap_or_default().to_owned();
            let name = if message.contains("which") {
                "chat.roll_clarify.json"
            } else if message.contains("roll") {
                "chat.roll.json"
            } else if message.contains("suggest") {
                "chat.suggestion.json"
            } else {
                "chat.answer.json"
            };
            let mut turn = fixture_json(name);
            // What the original service also sent, and the gateway must drop.
            turn["session_id"] = request["session_id"].clone();
            turn["source_url"] = json!("/api/source/tables-road-encounters?page=4");
            *fake.chats_answered.lock().unwrap() += 1;
            json_response(StatusCode::OK, serde_json::to_vec(&turn).unwrap())
        }
        ("DELETE", ["api", "chat", "sessions", _]) => StatusCode::NO_CONTENT.into_response(),
        ("POST", ["api", "books", "preflight"]) => {
            let request: Value = serde_json::from_slice(&body.unwrap_or_default()).unwrap_or_default();
            match request["name"].as_str() {
                Some("Exists.pdf") => error(StatusCode::CONFLICT, "exists"),
                Some("Full.pdf") => error(StatusCode::TOO_MANY_REQUESTS, "busy"),
                Some("Disk.pdf") => error(StatusCode::INSUFFICIENT_STORAGE, "insufficient_storage"),
                _ => StatusCode::NO_CONTENT.into_response(),
            }
        }
        ("PUT", ["api", "books", _]) => match body {
            Some(_) => json_response(StatusCode::ACCEPTED, fixture("job.queued.json")),
            None => error(StatusCode::BAD_REQUEST, "invalid"),
        },
        ("GET", ["api", "jobs"]) => ok("jobs.json"),
        ("GET", ["api", "jobs", id]) if *id == JOB => ok("job.done.json"),
        _ => error(StatusCode::NOT_FOUND, "not_found"),
    }
}

async fn name_contract(State(fake): State<Arc<Fake>>, mut response: Response) -> Response {
    if let Some(version) = *fake.contract.lock().unwrap() {
        response
            .headers_mut()
            .insert("x-sourcebooks-contract", HeaderValue::from_static(version));
    }
    response
}

/// Starts the fake service on a free local port and returns its URL.
async fn start(fake: Arc<Fake>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new()
        .fallback(serve)
        .layer(axum::middleware::map_response_with_state(
            fake.clone(),
            name_contract,
        ))
        .with_state(fake);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

struct Setup {
    app: TestApp,
    dm: Actor,
    player: Actor,
    fake: Arc<Fake>,
}

async fn setup() -> Setup {
    setup_with(&[]).await
}

async fn setup_with(extra: &[(&str, &str)]) -> Setup {
    let fake = Arc::new(Fake::default());
    let url = start(fake.clone()).await;
    let mut env = vec![("RAG_URL", url.as_str()), ("RAG_TOKEN", TOKEN)];
    env.extend_from_slice(extra);
    let app = TestApp::with_env(&env).await;
    let dm = app.setup_dm("gamemaster").await;
    let player = app.invite_player(&dm, "player-a", "Player A").await;
    fake.clear();
    Setup {
        app,
        dm,
        player,
        fake,
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Percent-encodes a query value.
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                (byte as char).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// A book upload as a browser sends it.
fn upload(
    cookie: &str,
    name: &str,
    content_type: &str,
    length: Option<u64>,
    chunks: Vec<Vec<u8>>,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/rag/books?name={}", encode(name)))
        .header("origin", ORIGIN)
        .header("cookie", cookie)
        .header("content-type", content_type);
    if let Some(length) = length {
        builder = builder.header("content-length", length);
    }
    let stream = futures_util::stream::iter(
        chunks
            .into_iter()
            .map(|chunk| Ok::<_, io::Error>(Bytes::from(chunk))),
    );
    builder.body(Body::from_stream(stream)).unwrap()
}

/// A PDF-looking body of `size` bytes.
fn pdf(size: usize) -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut state: u32 = 0x1234_5678;
    while bytes.len() < size {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        bytes.push(state.to_be_bytes()[0]);
    }
    bytes.truncate(size);
    bytes
}

/// The GET operations, with valid parameters.
fn reads() -> Vec<String> {
    vec![
        "/api/v1/rag/status".to_owned(),
        "/api/v1/rag/lookup?q=ash%20wyrmling".to_owned(),
        format!("/api/v1/rag/entities/{ENTITY}"),
        format!("/api/v1/rag/entities/{ENTITY}/source"),
        format!("/api/v1/rag/entities/{ENTITY}/source?page=12"),
        format!("/api/v1/rag/entities/{ENTITY}/foundry"),
        format!("/api/v1/rag/books/{BOOK}/source?page=12"),
        "/api/v1/rag/foundry".to_owned(),
        "/api/v1/rag/jobs".to_owned(),
        format!("/api/v1/rag/jobs/{JOB}"),
    ]
}

/// Every route of the module, with valid parameters, as a DM's own requests.
async fn every_route(app: &TestApp, cookie: &str) -> Vec<Response> {
    let mut responses = Vec::new();
    for uri in reads() {
        responses.push(app.get_as(&uri, cookie).await);
    }
    let conversation = Uuid::now_v7();
    responses.push(
        app.post(
            &format!("/api/v1/rag/conversations/{conversation}/messages"),
            Some(cookie),
            json!({"message": "What is an ash wyrmling?"}),
        )
        .await,
    );
    responses.push(
        app.call(
            Method::DELETE,
            &format!("/api/v1/rag/conversations/{conversation}"),
            Some(cookie),
            None,
        )
        .await,
    );
    responses.push(
        app.post(
            "/api/v1/rag/books/check",
            Some(cookie),
            json!({"name": "New Grimoire.pdf", "size": 1000}),
        )
        .await,
    );
    responses.push(
        app.send(upload(
            cookie,
            "New Grimoire.pdf",
            "application/pdf",
            Some(1000),
            vec![pdf(1000)],
        ))
        .await,
    );
    responses
}

async fn switch(app: &TestApp, cookie: &str, enabled: bool) -> Response {
    app.call(
        Method::PUT,
        "/api/v1/admin/modules/sourcebooks",
        Some(cookie),
        Some(json!({"enabled": enabled})),
    )
    .await
}

// ---- the switch (ADR-147) -----------------------------------------------------------------------

#[tokio::test]
async fn without_rag_url_the_module_is_off_and_can_t_be_switched_on() {
    let app = TestApp::new().await;
    let dm = app.setup_dm("gamemaster").await;
    let module = app.get_as("/api/v1/admin/modules/sourcebooks", &dm.cookie).await;
    assert_eq!(module.status(), StatusCode::OK);
    assert_eq!(
        body_json(module).await,
        json!({"enabled": false, "configured": false})
    );
    for response in every_route(&app, &dm.cookie).await {
        assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    }

    let before = app.snapshot().await;
    assert_error(
        switch(&app, &dm.cookie, true).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
    )
    .await;
    assert_eq!(before, app.snapshot().await, "a refused switch changed data");
    let module = app.get_as("/api/v1/admin/modules/sourcebooks", &dm.cookie).await;
    assert_eq!(body_json(module).await["enabled"], false);
}

#[tokio::test]
async fn a_configured_module_is_on_until_a_dm_switches_it_off() {
    let rag = setup().await;
    let module = rag
        .app
        .get_as("/api/v1/admin/modules/sourcebooks", &rag.dm.cookie)
        .await;
    assert_eq!(
        body_json(module).await,
        json!({"enabled": true, "configured": true})
    );

    let off = switch(&rag.app, &rag.dm.cookie, false).await;
    assert_eq!(off.status(), StatusCode::OK);
    assert_eq!(
        body_json(off).await,
        json!({"enabled": false, "configured": true})
    );
    // Off, every route answers as in a build without the module, and the service isn't asked.
    for response in every_route(&rag.app, &rag.dm.cookie).await {
        assert_error(response, StatusCode::NOT_FOUND, "not_found").await;
    }
    assert!(rag.fake.calls().is_empty(), "{:?}", rag.fake.calls());
    // Players and view-as get what they always get, so the answer doesn't tell them it's off.
    for uri in reads() {
        assert_error(
            rag.app.get_as(&uri, &rag.player.cookie).await,
            StatusCode::FORBIDDEN,
            "forbidden",
        )
        .await;
        let viewing_as = rag
            .app
            .call_viewing_as(
                Method::GET,
                &uri,
                Some(&rag.dm.cookie),
                &rag.player.id.to_string(),
                None,
            )
            .await;
        assert_error(viewing_as, StatusCode::FORBIDDEN, "forbidden").await;
    }

    let on = switch(&rag.app, &rag.dm.cookie, true).await;
    assert_eq!(body_json(on).await, json!({"enabled": true, "configured": true}));
    let status = rag.app.get_as("/api/v1/rag/status", &rag.dm.cookie).await;
    assert_eq!(status.status(), StatusCode::OK);
    assert_eq!(body_json(status).await["configured"], true);
}

#[tokio::test]
async fn only_a_dm_s_own_session_reads_or_flips_the_switch() {
    let rag = setup().await;
    for cookie in [None, Some(rag.player.cookie.as_str())] {
        let read = match cookie {
            Some(cookie) => rag.app.get_as("/api/v1/admin/modules/sourcebooks", cookie).await,
            None => rag.app.get("/api/v1/admin/modules/sourcebooks").await,
        };
        let flip = rag
            .app
            .call(
                Method::PUT,
                "/api/v1/admin/modules/sourcebooks",
                cookie,
                Some(json!({"enabled": false})),
            )
            .await;
        let (status, code) = if cookie.is_some() {
            (StatusCode::FORBIDDEN, "forbidden")
        } else {
            (StatusCode::UNAUTHORIZED, "unauthenticated")
        };
        assert_error(read, status, code).await;
        assert_error(flip, status, code).await;
    }
    let viewing_as = rag
        .app
        .call_viewing_as(
            Method::GET,
            "/api/v1/admin/modules/sourcebooks",
            Some(&rag.dm.cookie),
            &rag.player.id.to_string(),
            None,
        )
        .await;
    assert_error(viewing_as, StatusCode::FORBIDDEN, "forbidden").await;
    let viewing_as = rag
        .app
        .call_viewing_as(
            Method::PUT,
            "/api/v1/admin/modules/sourcebooks",
            Some(&rag.dm.cookie),
            &rag.player.id.to_string(),
            Some(json!({"enabled": false})),
        )
        .await;
    assert_error(viewing_as, StatusCode::FORBIDDEN, "view_as_read_only").await;
    // Still on.
    let module = rag
        .app
        .get_as("/api/v1/admin/modules/sourcebooks", &rag.dm.cookie)
        .await;
    assert_eq!(body_json(module).await["enabled"], true);
}

// ---- not configured -----------------------------------------------------------------------------

#[tokio::test]
async fn switched_on_without_rag_url_the_status_says_so_and_everything_else_is_unavailable() {
    let app = TestApp::new().await;
    let dm = app.setup_dm("gamemaster").await;
    // Switched on while RAG_URL was set, and started again without it.
    let mut conn = app.db.write().await.unwrap();
    loreforge_server::rag::module::set_enabled(&mut conn, true, 1)
        .await
        .unwrap();
    conn.commit().await.unwrap();
    let status = app.get_as("/api/v1/rag/status", &dm.cookie).await;
    assert_eq!(status.status(), StatusCode::OK);
    let status = body_json(status).await;
    assert_eq!(status["configured"], false);
    assert_eq!(status["reachable"], false);
    assert_eq!(status["maxUploadMb"], 0);

    for uri in reads().into_iter().skip(1) {
        assert_error(
            app.get_as(&uri, &dm.cookie).await,
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
        )
        .await;
    }
    let conversation = Uuid::now_v7();
    let chat = app
        .post(
            &format!("/api/v1/rag/conversations/{conversation}/messages"),
            Some(&dm.cookie),
            json!({"message": "What is an ash wyrmling?"}),
        )
        .await;
    assert_error(chat, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    let forget = app
        .call(
            Method::DELETE,
            &format!("/api/v1/rag/conversations/{conversation}"),
            Some(&dm.cookie),
            None,
        )
        .await;
    assert_error(forget, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    let check = app
        .post(
            "/api/v1/rag/books/check",
            Some(&dm.cookie),
            json!({"name": "New Grimoire.pdf", "size": 1000}),
        )
        .await;
    assert_error(check, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    let body = pdf(1000);
    let response = app
        .send(upload(
            &dm.cookie,
            "New Grimoire.pdf",
            "application/pdf",
            Some(1000),
            vec![body],
        ))
        .await;
    assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
}

// ---- access ------------------------------------------------------------------------------------

#[tokio::test]
async fn players_and_view_as_are_refused_before_the_service_is_asked() {
    let rag = setup().await;
    let conversation = Uuid::now_v7();
    for uri in reads() {
        assert_error(
            rag.app.get_as(&uri, &rag.player.cookie).await,
            StatusCode::FORBIDDEN,
            "forbidden",
        )
        .await;
        let viewing_as = rag
            .app
            .call_viewing_as(
                Method::GET,
                &uri,
                Some(&rag.dm.cookie),
                &rag.player.id.to_string(),
                None,
            )
            .await;
        assert_error(viewing_as, StatusCode::FORBIDDEN, "forbidden").await;
    }
    let chat = rag
        .app
        .post(
            &format!("/api/v1/rag/conversations/{conversation}/messages"),
            Some(&rag.player.cookie),
            json!({"message": "hello"}),
        )
        .await;
    assert_error(chat, StatusCode::FORBIDDEN, "forbidden").await;
    let response = rag
        .app
        .send(upload(
            &rag.player.cookie,
            "New Grimoire.pdf",
            "application/pdf",
            Some(100),
            vec![pdf(100)],
        ))
        .await;
    assert_error(response, StatusCode::FORBIDDEN, "forbidden").await;
    assert!(rag.fake.calls().is_empty(), "{:?}", rag.fake.calls());
}

// ---- status and lookups -------------------------------------------------------------------------

#[tokio::test]
async fn the_status_reports_the_service() {
    let rag = setup_with(&[("RAG_MAX_UPLOAD_MB", "100")]).await;
    let status = body_json(rag.app.get_as("/api/v1/rag/status", &rag.dm.cookie).await).await;
    assert_eq!(status["configured"], true);
    assert_eq!(status["reachable"], true);
    assert_eq!(status["ready"], true);
    assert_eq!(status["outdated"], false);
    assert_eq!(status["version"], "0.1.0");
    // The model Loreforge names (ADR-161), and whether the service has it.
    assert_eq!(status["llm"]["model"], "inkling-2-mini:26b-a5b");
    assert_eq!(status["llm"]["modelReady"], true);
    assert_eq!(status["stats"]["byKind"]["creature"], 3);
    assert_eq!(status["stats"]["needsReview"], 1);
    assert_eq!(status["ingest"]["queued"], 0);
    assert!(status["ingest"].get("running").is_none());
    // The smaller of the gateway's and the service's limits.
    assert_eq!(status["maxUploadMb"], 100);
}

#[tokio::test]
async fn sourcebooks_asks_for_the_model_the_dm_picked() {
    // The service has no model of its own (ADR-161): every question names the Assistant's.
    let rag = setup().await;
    let uri = format!("/api/v1/rag/conversations/{}/messages", Uuid::now_v7());
    let ask = || async {
        let response = rag
            .app
            .post(
                &uri,
                Some(&rag.dm.cookie),
                json!({"message": "What does Cinder Breath do?"}),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let call = rag.fake.calls_to("/api/chat").pop().unwrap();
        serde_json::from_slice::<Value>(call.body.as_deref().unwrap()).unwrap()["llm"].clone()
    };
    assert_eq!(
        ask().await,
        json!({"model": "inkling-2-mini:26b-a5b", "think": true})
    );
    let picked = rag
        .app
        .call(
            Method::PUT,
            "/api/v1/admin/modules/assistant/local",
            Some(&rag.dm.cookie),
            Some(json!({"model": "gemma-4-12b"})),
        )
        .await;
    assert_eq!(picked.status(), StatusCode::OK);
    assert_eq!(
        ask().await,
        json!({"model": "gemma4:12b-it-q4_K_M", "think": true})
    );
    // The status asks about that model, and names it.
    let status = body_json(rag.app.get_as("/api/v1/rag/status", &rag.dm.cookie).await).await;
    assert_eq!(status["llm"]["model"], "gemma4:12b-it-q4_K_M");
    assert_eq!(status["llm"]["modelReady"], true);
    let asked = rag.fake.calls_to("/api/status").pop().unwrap();
    assert_eq!(asked.query.as_deref(), Some("model=gemma4%3A12b-it-q4_K_M"));
}

#[tokio::test]
async fn every_call_carries_the_token() {
    let rag = setup().await;
    let response = rag
        .app
        .get_as("/api/v1/rag/lookup?q=ash%20wyrmling", &rag.dm.cookie)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    rag.app.get_as("/api/v1/rag/status", &rag.dm.cookie).await;
    let calls = rag.fake.calls();
    assert_eq!(calls.len(), 2);
    for call in calls {
        assert_eq!(
            call.headers[header::AUTHORIZATION],
            format!("Bearer {TOKEN}"),
            "{}",
            call.path
        );
        // Nothing of the DM's session goes to the service.
        assert!(call.headers.get(header::COOKIE).is_none());
    }
}

#[tokio::test]
async fn lookups_come_back_as_views() {
    let rag = setup().await;
    let response = rag
        .app
        .get_as("/api/v1/rag/lookup?q=ash%20wyrmling&pick=2", &rag.dm.cookie)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = body_bytes(response).await;
    let lookup: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(lookup["kind"], "statblock");
    assert_eq!(lookup["resolvedFrom"], "ash wyrmling");
    assert_eq!(lookup["entity"]["bookId"], BOOK);
    assert_eq!(lookup["entity"]["sourcePdf"], "Example Bestiary.pdf");
    assert_eq!(lookup["entity"]["needsReview"], false);
    assert!(lookup.get("data").is_none(), "{lookup}");
    let raw = text(&bytes);
    for key in ["resolved_from", "source_pdf", "book_id", "needs_review"] {
        assert!(!raw.contains(key), "{key} in {raw}");
    }
    let call = rag.fake.calls_to("/api/ask").pop().unwrap();
    assert_eq!(call.query.as_deref(), Some("q=ash+wyrmling&pick=2"));

    let ambiguous = body_json(rag.app.get_as("/api/v1/rag/lookup?q=ash", &rag.dm.cookie).await).await;
    assert_eq!(ambiguous["kind"], "disambiguation");
    assert_eq!(ambiguous["candidates"].as_array().unwrap().len(), 2);
    assert!(ambiguous.get("entity").is_none());
    let missing = body_json(
        rag.app
            .get_as("/api/v1/rag/lookup?q=grskvel", &rag.dm.cookie)
            .await,
    )
    .await;
    assert_eq!(missing["kind"], "notFound");
}

#[tokio::test]
async fn invalid_lookups_and_ids_never_reach_the_service() {
    let rag = setup().await;
    let long = "x".repeat(201);
    for uri in [
        "/api/v1/rag/lookup".to_owned(),
        "/api/v1/rag/lookup?q=".to_owned(),
        "/api/v1/rag/lookup?q=%20%20".to_owned(),
        format!("/api/v1/rag/lookup?q={long}"),
        "/api/v1/rag/lookup?q=ash&pick=0".to_owned(),
        "/api/v1/rag/lookup?q=ash&pick=11".to_owned(),
        "/api/v1/rag/lookup?q=ash&pick=many".to_owned(),
        format!("/api/v1/rag/entities/{ENTITY}/source?page=0"),
        format!("/api/v1/rag/books/{BOOK}/source"),
        format!("/api/v1/rag/books/{BOOK}/source?page=-1"),
    ] {
        assert_error(
            rag.app.get_as(&uri, &rag.dm.cookie).await,
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_query",
        )
        .await;
    }
    for uri in [
        "/api/v1/rag/entities/Not_An_Id",
        "/api/v1/rag/entities/-leading-dash",
        "/api/v1/rag/entities/%2E%2E/source",
        "/api/v1/rag/entities/a%2Fb/foundry",
        "/api/v1/rag/books/BOOK/source?page=1",
        "/api/v1/rag/jobs/not-hex-at-all",
        "/api/v1/rag/jobs/abc",
    ] {
        assert_error(
            rag.app.get_as(uri, &rag.dm.cookie).await,
            StatusCode::NOT_FOUND,
            "not_found",
        )
        .await;
    }
    assert!(rag.fake.calls().is_empty(), "{:?}", rag.fake.calls());
}

#[tokio::test]
async fn entities_and_jobs_map_the_service_answers() {
    let rag = setup().await;
    let entity = body_json(
        rag.app
            .get_as(&format!("/api/v1/rag/entities/{ENTITY}"), &rag.dm.cookie)
            .await,
    )
    .await;
    assert_eq!(entity["entity"]["id"], ENTITY);
    assert_eq!(entity["entity"]["pages"], json!([12]));
    assert!(entity["text"].as_str().unwrap().starts_with("Ash Wyrmling"));
    assert_error(
        rag.app
            .get_as("/api/v1/rag/entities/missing-entity", &rag.dm.cookie)
            .await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;

    let jobs = body_json(rag.app.get_as("/api/v1/rag/jobs", &rag.dm.cookie).await).await;
    let jobs = jobs.as_array().unwrap();
    assert_eq!(jobs.len(), 3);
    assert_eq!(jobs[0]["status"], "done");
    assert_eq!(jobs[0]["createdAt"], "2026-10-10T00:00:00Z");
    assert!(jobs[0].get("duplicateOf").is_none(), "{}", jobs[0]);
    assert_eq!(jobs[1]["error"], "The PDF could not be opened.");
    // An upload the service found to be a copy of a book it has: done, nothing added.
    assert_eq!(jobs[2]["id"], "5d7c3e9a1f20");
    assert_eq!(jobs[2]["status"], "done");
    assert_eq!(jobs[2]["entities"], 0);
    assert_eq!(jobs[2]["duplicateOf"], "Example Bestiary.pdf");
    assert_eq!(jobs[2]["files"], json!(["Example Bestiary Copy.pdf"]));
    let job = body_json(
        rag.app
            .get_as(&format!("/api/v1/rag/jobs/{JOB}"), &rag.dm.cookie)
            .await,
    )
    .await;
    assert_eq!(job["entities"], 42);
    assert!(job.get("finishedAt").is_some());
    assert_error(
        rag.app
            .get_as("/api/v1/rag/jobs/0b8e6d2c5a91", &rag.dm.cookie)
            .await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
}

// ---- failures -----------------------------------------------------------------------------------

#[tokio::test]
async fn a_token_the_service_refuses_makes_it_unavailable() {
    let rag = setup().await;
    *rag.fake.unauthorized.lock().unwrap() = true;
    let status = body_json(rag.app.get_as("/api/v1/rag/status", &rag.dm.cookie).await).await;
    assert_eq!(status["configured"], true);
    assert_eq!(status["reachable"], false);
    assert_error(
        rag.app.get_as("/api/v1/rag/lookup?q=ash", &rag.dm.cookie).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
    )
    .await;
}

/// Loreforge and the service are updated one after the other (ADR-163): while they speak different
/// versions of the contract, Sourcebooks pauses and the status says why.
#[tokio::test]
async fn a_service_with_another_contract_waits_for_its_update() {
    let rag = setup().await;
    for version in ["1", "3", "two"] {
        *rag.fake.contract.lock().unwrap() = Some(version);
        let status = body_json(rag.app.get_as("/api/v1/rag/status", &rag.dm.cookie).await).await;
        assert_eq!(
            (&status["reachable"], &status["ready"], &status["outdated"]),
            (&json!(true), &json!(false), &json!(true)),
            "{version}"
        );
        assert!(status.get("version").is_none(), "{status}");
        for uri in [
            "/api/v1/rag/lookup?q=ash".to_owned(),
            // Not "no such entity": the answer isn't read at all.
            "/api/v1/rag/entities/nothing-here".to_owned(),
            "/api/v1/rag/jobs".to_owned(),
        ] {
            assert_error(
                rag.app.get_as(&uri, &rag.dm.cookie).await,
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
            )
            .await;
        }
    }
    // Updated, it works again; so does a service that names the gateway's own version.
    *rag.fake.contract.lock().unwrap() = Some("2");
    let status = body_json(rag.app.get_as("/api/v1/rag/status", &rag.dm.cookie).await).await;
    assert_eq!(
        (&status["ready"], &status["outdated"]),
        (&json!(true), &json!(false))
    );
}

#[tokio::test]
async fn malformed_answers_make_it_unavailable() {
    let rag = setup().await;
    *rag.fake.malformed.lock().unwrap() = true;
    let status = body_json(rag.app.get_as("/api/v1/rag/status", &rag.dm.cookie).await).await;
    assert_eq!(status["reachable"], false);
    for uri in [
        "/api/v1/rag/lookup?q=ash".to_owned(),
        format!("/api/v1/rag/entities/{ENTITY}"),
        "/api/v1/rag/jobs".to_owned(),
    ] {
        assert_error(
            rag.app.get_as(&uri, &rag.dm.cookie).await,
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
        )
        .await;
    }
}

#[tokio::test]
async fn a_service_that_is_gone_is_unavailable() {
    // Nothing listens on the port any more.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let app = TestApp::with_env(&[("RAG_URL", url.as_str()), ("RAG_TOKEN", TOKEN)]).await;
    let dm = app.setup_dm("gamemaster").await;
    let status = body_json(app.get_as("/api/v1/rag/status", &dm.cookie).await).await;
    assert_eq!(
        (status["configured"].clone(), status["reachable"].clone()),
        (json!(true), json!(false))
    );
    assert_error(
        app.get_as("/api/v1/rag/lookup?q=ash", &dm.cookie).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
    )
    .await;
}

// ---- files --------------------------------------------------------------------------------------

#[tokio::test]
async fn page_pictures_are_pngs_with_loreforge_headers_only() {
    let rag = setup().await;
    let response = rag
        .app
        .get_as(
            &format!("/api/v1/rag/entities/{ENTITY}/source?page=12"),
            &rag.dm.cookie,
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers().clone();
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(headers[header::CONTENT_SECURITY_POLICY], API_CSP);
    assert_eq!(headers[header::CACHE_CONTROL], "private, max-age=3600");
    assert_eq!(
        headers[header::CONTENT_DISPOSITION],
        format!("inline; filename=\"{ENTITY}-p12.png\"")
    );
    for leaked in ["x-upstream-secret", "set-cookie", "access-control-allow-origin"] {
        assert!(headers.get(leaked).is_none(), "{leaked}");
    }
    assert_eq!(body_bytes(response).await, fixture("page.png"));
    let call = rag.fake.calls().pop().unwrap();
    assert_eq!(call.path, format!("/api/entities/{ENTITY}/source"));
    assert_eq!(call.query.as_deref(), Some("page=12"));

    let page = rag
        .app
        .get_as(
            &format!("/api/v1/rag/books/{BOOK}/source?page=12"),
            &rag.dm.cookie,
        )
        .await;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(page.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(body_bytes(page).await, fixture("page.png"));
    let call = rag.fake.calls().pop().unwrap();
    assert_eq!(call.path, format!("/api/books/{BOOK}/pages/12"));
}

#[tokio::test]
async fn foundry_documents_are_attachments() {
    let rag = setup().await;
    let response = rag
        .app
        .get_as(&format!("/api/v1/rag/entities/{ENTITY}/foundry"), &rag.dm.cookie)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        response.headers()[header::CONTENT_DISPOSITION],
        format!("attachment; filename=\"{ENTITY}.foundry.json\"")
    );
    assert!(response.headers().get("x-upstream-secret").is_none());
    assert_eq!(body_bytes(response).await, fixture("foundry.entity.json"));
    assert_error(
        rag.app
            .get_as("/api/v1/rag/entities/spell-fireball/foundry", &rag.dm.cookie)
            .await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
}

#[tokio::test]
async fn the_library_export_runs_one_at_a_time() {
    let rag = setup().await;
    let first = rag.app.get_as("/api/v1/rag/foundry", &rag.dm.cookie).await;
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(first.headers()[header::CONTENT_TYPE], "application/zip");
    assert_eq!(first.headers()[header::CACHE_CONTROL], "no-store");
    let disposition = first.headers()[header::CONTENT_DISPOSITION]
        .to_str()
        .unwrap()
        .to_owned();
    let name = disposition
        .strip_prefix("attachment; filename=\"foundry-library-")
        .and_then(|rest| rest.strip_suffix(".zip\""))
        .unwrap_or_else(|| panic!("{disposition}"));
    assert!(
        name.len() == 8 && name.bytes().all(|b| b.is_ascii_digit()),
        "{disposition}"
    );
    // While the first is still being sent, a second is refused.
    assert_error(
        rag.app.get_as("/api/v1/rag/foundry", &rag.dm.cookie).await,
        StatusCode::CONFLICT,
        "download_in_progress",
    )
    .await;
    assert_eq!(body_bytes(first).await, fixture("foundry-library.zip"));
    let again = rag.app.get_as("/api/v1/rag/foundry", &rag.dm.cookie).await;
    assert_eq!(again.status(), StatusCode::OK);
    assert_eq!(body_bytes(again).await, fixture("foundry-library.zip"));
}

// ---- chat ---------------------------------------------------------------------------------------

#[tokio::test]
async fn each_dm_has_their_own_sessions_and_never_sees_their_ids() {
    let rag = setup().await;
    // The player becomes a second DM.
    let promoted = rag
        .app
        .call(
            Method::POST,
            &format!("/api/v1/users/{}/promote", rag.player.id),
            Some(&rag.dm.cookie),
            None,
        )
        .await;
    assert_eq!(promoted.status(), StatusCode::OK);
    rag.fake.clear();
    let conversation = Uuid::now_v7();
    let uri = format!("/api/v1/rag/conversations/{conversation}/messages");
    let mut sessions = Vec::new();
    for (dm, message) in [
        (&rag.dm, "What does Cinder Breath do?"),
        (&rag.player, "roll on road encounters"),
        (&rag.dm, "suggest a fiery ambush"),
        (&rag.dm, "which table?"),
    ] {
        let response = rag
            .app
            .post(&uri, Some(&dm.cookie), json!({"message": message}))
            .await;
        assert_eq!(response.status(), StatusCode::OK, "{message}");
        let bytes = body_bytes(response).await;
        let call = rag.fake.calls_to("/api/chat").pop().unwrap();
        let sent: Value = serde_json::from_slice(call.body.as_deref().unwrap()).unwrap();
        let session = sent["session_id"].as_str().unwrap().to_owned();
        assert_eq!(session.len(), 32);
        assert!(
            session
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert_eq!(sent["message"], message);
        let raw = text(&bytes);
        for leaked in ["session_id", "source_url", "/api/source", session.as_str()] {
            assert!(!raw.contains(leaked), "{leaked} in {raw}");
        }
        sessions.push((dm.id, session, serde_json::from_slice::<Value>(&bytes).unwrap()));
    }
    // The same conversation id, two DMs: two sessions. One DM: one session.
    assert_ne!(sessions[0].1, sessions[1].1);
    assert_eq!(sessions[0].1, sessions[2].1);

    let answer = &sessions[0].2;
    assert_eq!(answer["mode"], "answer");
    assert_eq!(answer["sources"][0]["bookId"], BOOK);
    let roll = &sessions[1].2;
    assert_eq!(roll["mode"], "roll");
    assert_eq!(roll["outcome"], "hit");
    assert_eq!(
        roll["source"],
        json!({"entityId": "tables-road-encounters-78c20092-table-road-encounters-p4", "page": 4})
    );
    assert_eq!(roll["rows"][0]["match"], true);
    assert_eq!(roll["alternatives"][0]["card"], 2);
    let suggestion = &sessions[2].2;
    assert_eq!(suggestion["mode"], "suggestion");
    assert_eq!(suggestion["queryUsed"], "fire creature ambush low level");
    assert_eq!(suggestion["suggestions"].as_array().unwrap().len(), 2);
    assert!(suggestion.get("roll").is_none());
    let clarify = &sessions[3].2;
    assert_eq!(clarify["outcome"], "clarify");
    assert!(clarify.get("source").is_none() && clarify.get("table").is_none());
    assert_eq!(clarify["options"].as_array().unwrap().len(), 2);
    assert_eq!(clarify["excluded"][0]["why"], "the dice column is unreadable");

    // Forgetting a conversation forgets this DM's session only.
    let forget = rag
        .app
        .call(
            Method::DELETE,
            &format!("/api/v1/rag/conversations/{conversation}"),
            Some(&rag.player.cookie),
            None,
        )
        .await;
    assert_eq!(forget.status(), StatusCode::NO_CONTENT);
    let call = rag.fake.calls_to("/api/chat/sessions/").pop().unwrap();
    assert_eq!(call.method, Method::DELETE);
    assert_eq!(call.path, format!("/api/chat/sessions/{}", sessions[1].1));
}

#[tokio::test]
async fn messages_are_checked_before_they_are_sent() {
    let rag = setup().await;
    let uri = format!("/api/v1/rag/conversations/{}/messages", Uuid::now_v7());
    for message in [String::new(), "   ".to_owned(), "x".repeat(2001)] {
        let response = rag
            .app
            .post(&uri, Some(&rag.dm.cookie), json!({"message": message}))
            .await;
        assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_body").await;
    }
    let response = rag
        .app
        .post(
            &uri,
            Some(&rag.dm.cookie),
            json!({"message": "hi", "session_id": "0123456789ab"}),
        )
        .await;
    assert_error(response, StatusCode::UNPROCESSABLE_ENTITY, "invalid_body").await;
    assert_error(
        rag.app
            .post(
                "/api/v1/rag/conversations/not-a-uuid/messages",
                Some(&rag.dm.cookie),
                json!({"message": "hi"}),
            )
            .await,
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await;
    assert!(rag.fake.calls().is_empty());
}

async fn wait_for_chat(fake: &Fake) {
    for _ in 0..500 {
        if !fake.calls_to("/api/chat").is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the chat never reached the service");
}

fn chat_request(cookie: &str, message: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/rag/conversations/{}/messages", Uuid::now_v7()))
        .header("origin", ORIGIN)
        .header("cookie", cookie)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({"message": message})).unwrap(),
        ))
        .unwrap()
}

#[tokio::test]
async fn one_answer_is_written_at_a_time() {
    let rag = setup().await;
    let hold = Arc::new(Notify::new());
    *rag.fake.hold_chat.lock().unwrap() = Some(hold.clone());
    let router = rag.app.router.clone();
    let first = tokio::spawn(router.oneshot(chat_request(&rag.dm.cookie, "first")));
    wait_for_chat(&rag.fake).await;
    let second = rag.app.send(chat_request(&rag.dm.cookie, "second")).await;
    assert_eq!(
        second
            .headers()
            .get(header::RETRY_AFTER)
            .map(|v| v.to_str().unwrap().to_owned()),
        Some("2".to_owned())
    );
    assert_error(second, StatusCode::TOO_MANY_REQUESTS, "busy").await;
    hold.notify_one();
    let first = first.await.unwrap().unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(rag.fake.calls_to("/api/chat").len(), 1);
}

#[tokio::test]
async fn a_dm_who_goes_away_still_holds_the_chat_until_the_service_answers() {
    let rag = setup().await;
    let hold = Arc::new(Notify::new());
    *rag.fake.hold_chat.lock().unwrap() = Some(hold.clone());
    let router = rag.app.router.clone();
    let first = tokio::spawn(router.oneshot(chat_request(&rag.dm.cookie, "first")));
    wait_for_chat(&rag.fake).await;
    // The browser goes away (a reload): its request is dropped while the service still writes.
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());

    // The service is still writing that answer, so another chat waits its turn.
    for _ in 0..3 {
        let second = tokio::time::timeout(
            Duration::from_secs(5),
            rag.app.send(chat_request(&rag.dm.cookie, "second")),
        )
        .await
        .expect("refused at once, not sent to the service");
        assert_error(second, StatusCode::TOO_MANY_REQUESTS, "busy").await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(rag.fake.calls_to("/api/chat").len(), 1);

    // Once the service has answered, the next chat goes through.
    *rag.fake.hold_chat.lock().unwrap() = None;
    hold.notify_one();
    let mut answered = None;
    for _ in 0..200 {
        let next = rag.app.send(chat_request(&rag.dm.cookie, "third")).await;
        if next.status() != StatusCode::TOO_MANY_REQUESTS {
            answered = Some(next);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let answered = answered.expect("the chat permit came back");
    assert_eq!(answered.status(), StatusCode::OK);
    assert_eq!(*rag.fake.chats_answered.lock().unwrap(), 2);
    assert_eq!(rag.fake.calls_to("/api/chat").len(), 2);
}

#[tokio::test]
async fn a_chat_that_takes_too_long_is_unavailable() {
    let rag = setup_with(&[("RAG_CHAT_TIMEOUT_SECS", "5")]).await;
    // The answer never comes.
    *rag.fake.hold_chat.lock().unwrap() = Some(Arc::new(Notify::new()));
    let started = std::time::Instant::now();
    let response = rag.app.send(chat_request(&rag.dm.cookie, "slow")).await;
    assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(5) && waited < Duration::from_secs(15),
        "{waited:?}"
    );
}

// ---- uploads ------------------------------------------------------------------------------------

#[tokio::test]
async fn a_book_streams_through_byte_for_byte() {
    let rag = setup().await;
    let book = pdf(300 * 1024);
    let chunks: Vec<Vec<u8>> = book.chunks(16 * 1024).map(<[u8]>::to_vec).collect();
    let response = rag
        .app
        .send(upload(
            &rag.dm.cookie,
            "New Grimoire.pdf",
            "application/pdf",
            Some(book.len() as u64),
            chunks,
        ))
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let job = body_json(response).await;
    assert_eq!(job["id"], JOB);
    assert_eq!(job["status"], "queued");
    assert_eq!(job["files"], json!(["New Grimoire.pdf"]));
    assert!(job.get("finishedAt").is_none());

    let calls = rag.fake.calls();
    assert_eq!(calls.len(), 2, "a preflight, then the upload");
    let preflight: Value = serde_json::from_slice(calls[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(calls[0].path, "/api/books/preflight");
    assert_eq!(preflight, json!({"name": "New Grimoire.pdf", "size": book.len()}));
    let put = &calls[1];
    assert_eq!(put.method, Method::PUT);
    assert_eq!(put.path, "/api/books/New%20Grimoire.pdf");
    assert_eq!(put.headers[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(put.headers[header::CONTENT_LENGTH], book.len().to_string());
    assert!(
        put.headers.get(header::TRANSFER_ENCODING).is_none(),
        "{:?}",
        put.headers
    );
    assert!(
        put.body.as_deref() == Some(book.as_slice()),
        "the book arrived changed"
    );
}

#[tokio::test]
async fn uploads_are_checked_before_anything_is_sent() {
    let rag = setup_with(&[("RAG_MAX_UPLOAD_MB", "1")]).await;
    let cookie = &rag.dm.cookie;
    let small = pdf(1000);
    // Not a PDF body.
    let response = rag
        .app
        .send(upload(
            cookie,
            "New Grimoire.pdf",
            "application/json",
            Some(1000),
            vec![small.clone()],
        ))
        .await;
    assert_error(
        response,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "unsupported_media_type",
    )
    .await;
    // Names the service would refuse.
    for name in [
        "CON.pdf",
        "con.notes.pdf",
        "../x.pdf",
        "a/b.pdf",
        "a\\b.pdf",
        ".hidden.pdf",
        "trailing .pdf",
        "notes.txt",
        "",
    ] {
        let response = rag
            .app
            .send(upload(
                cookie,
                name,
                "application/pdf",
                Some(1000),
                vec![small.clone()],
            ))
            .await;
        assert_error(response, StatusCode::BAD_REQUEST, "invalid_upload").await;
    }
    // No length, or too short for a PDF.
    let response = rag
        .app
        .send(upload(
            cookie,
            "New Grimoire.pdf",
            "application/pdf",
            None,
            vec![small.clone()],
        ))
        .await;
    assert_error(response, StatusCode::BAD_REQUEST, "invalid_upload").await;
    let response = rag
        .app
        .send(upload(
            cookie,
            "New Grimoire.pdf",
            "application/pdf",
            Some(4),
            vec![b"%PDF".to_vec()],
        ))
        .await;
    assert_error(response, StatusCode::BAD_REQUEST, "invalid_upload").await;
    // Larger than RAG_MAX_UPLOAD_MB, by its Content-Length.
    let response = rag
        .app
        .send(upload(
            cookie,
            "New Grimoire.pdf",
            "application/pdf",
            Some(2 * 1024 * 1024),
            vec![small.clone()],
        ))
        .await;
    assert_error(response, StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large").await;
    assert!(rag.fake.calls().is_empty(), "{:?}", rag.fake.calls());
}

#[tokio::test]
async fn an_upload_longer_than_its_length_or_not_a_pdf_is_cut_off() {
    let rag = setup().await;
    let cookie = &rag.dm.cookie;
    // Twenty bytes where ten were announced.
    let response = rag
        .app
        .send(upload(
            cookie,
            "New Grimoire.pdf",
            "application/pdf",
            Some(10),
            vec![pdf(8), pdf(12)],
        ))
        .await;
    assert_error(response, StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large").await;
    // Not a PDF, even split across chunks.
    let response = rag
        .app
        .send(upload(
            cookie,
            "New Grimoire.pdf",
            "application/pdf",
            Some(10),
            vec![b"%P".to_vec(), b"NG-12345".to_vec()],
        ))
        .await;
    assert_error(response, StatusCode::BAD_REQUEST, "invalid_upload").await;
    // Shorter than announced.
    let response = rag
        .app
        .send(upload(
            cookie,
            "New Grimoire.pdf",
            "application/pdf",
            Some(100),
            vec![pdf(50)],
        ))
        .await;
    assert_error(response, StatusCode::BAD_REQUEST, "invalid_upload").await;
    // The service never got a complete body.
    for call in rag.fake.calls() {
        if call.method == Method::PUT {
            assert!(call.body.is_none(), "{} got a whole body", call.path);
        }
    }
}

#[tokio::test]
async fn the_service_refusals_map_to_this_api() {
    let rag = setup().await;
    let cookie = &rag.dm.cookie;
    for (name, status, code) in [
        ("Exists.pdf", StatusCode::CONFLICT, "invalid_upload"),
        ("Full.pdf", StatusCode::TOO_MANY_REQUESTS, "busy"),
        ("Disk.pdf", StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
    ] {
        let response = rag
            .app
            .send(upload(cookie, name, "application/pdf", Some(100), vec![pdf(100)]))
            .await;
        assert_error(response, status, code).await;
        let check = rag
            .app
            .post(
                "/api/v1/rag/books/check",
                Some(cookie),
                json!({"name": name, "size": 100}),
            )
            .await;
        assert_error(check, status, code).await;
    }
    // Refused at the preflight: no upload was sent.
    assert!(rag.fake.calls().iter().all(|call| call.method != Method::PUT));

    let check = rag
        .app
        .post(
            "/api/v1/rag/books/check",
            Some(cookie),
            json!({"name": "New Grimoire.pdf", "size": 100}),
        )
        .await;
    assert_eq!(check.status(), StatusCode::NO_CONTENT);
    rag.fake.clear();
    for (name, size) in [("CON.pdf", 100), ("x.pdf", 1), ("x.pdf", 1u64 << 40)] {
        let check = rag
            .app
            .post(
                "/api/v1/rag/books/check",
                Some(cookie),
                json!({"name": name, "size": size}),
            )
            .await;
        let expected = if size > 100 {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::BAD_REQUEST
        };
        assert_eq!(check.status(), expected, "{name} {size}");
    }
    assert!(rag.fake.calls().is_empty());
}

/// Short upload time limits, so a stalled upload ends within the test; the two differ, so the
/// time taken tells which one ended it.
const IDLE: Duration = Duration::from_secs(1);
const ANSWER: Duration = Duration::from_secs(3);

async fn setup_with_short_upload_timeouts() -> Setup {
    let rag = setup().await;
    rag.app
        .state
        .rag
        .set_upload_timeouts(loreforge_server::rag::client::UploadTimeouts {
            idle: IDLE,
            answer: ANSWER,
        });
    rag
}

/// Sends an upload, which must be answered after `at_least` and within 15 s.
async fn upload_within(
    rag: &Setup,
    request: Request<Body>,
    at_least: Duration,
) -> (Response<Body>, Duration) {
    let started = std::time::Instant::now();
    let response = tokio::time::timeout(Duration::from_secs(15), rag.app.send(request))
        .await
        .expect("the upload was still waiting after 15 s");
    let took = started.elapsed();
    assert!(took >= at_least, "{took:?}");
    (response, took)
}

/// After a stalled upload, the next one is taken: the upload permit came back.
async fn assert_uploads_work_again(rag: &Setup) {
    *rag.fake.stall_upload.lock().unwrap() = None;
    let book = pdf(1000);
    let response = rag
        .app
        .send(upload(
            &rag.dm.cookie,
            "Next Grimoire.pdf",
            "application/pdf",
            Some(1000),
            vec![book],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
}

#[tokio::test]
async fn a_service_that_never_answers_an_upload_is_unavailable() {
    let rag = setup_with_short_upload_timeouts().await;
    *rag.fake.stall_upload.lock().unwrap() = Some(Stall::AfterBody);
    let book = pdf(64 * 1024);
    let chunks: Vec<Vec<u8>> = book.chunks(8 * 1024).map(<[u8]>::to_vec).collect();
    // Chunks kept coming, so only the answer's limit ends it.
    let (response, _) = upload_within(
        &rag,
        upload(
            &rag.dm.cookie,
            "New Grimoire.pdf",
            "application/pdf",
            Some(book.len() as u64),
            chunks,
        ),
        ANSWER,
    )
    .await;
    assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    // The service got the whole book, then said nothing.
    let put = rag
        .fake
        .calls()
        .into_iter()
        .find(|call| call.method == Method::PUT)
        .unwrap();
    assert!(put.body.as_deref() == Some(book.as_slice()));
    assert_uploads_work_again(&rag).await;
}

#[tokio::test]
async fn a_service_that_stops_reading_an_upload_is_unavailable() {
    let rag = setup_with_short_upload_timeouts().await;
    *rag.fake.stall_upload.lock().unwrap() = Some(Stall::BeforeBody);
    // Far more than the connection's buffers hold, so the gateway's writes back up.
    let length = 64 * 1024 * 1024;
    let mut chunks = vec![b"%PDF-1.7\n".to_vec()];
    let mut queued = chunks[0].len();
    while queued < length {
        let chunk = (length - queued).min(1024 * 1024);
        chunks.push(vec![0; chunk]);
        queued += chunk;
    }
    let (response, took) = upload_within(
        &rag,
        upload(
            &rag.dm.cookie,
            "New Grimoire.pdf",
            "application/pdf",
            Some(length as u64),
            chunks,
        ),
        IDLE,
    )
    .await;
    assert!(took < ANSWER, "ended by the idle limit: {took:?}");
    assert_error(response, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    assert_uploads_work_again(&rag).await;
}

#[tokio::test]
async fn a_browser_that_stops_sending_an_upload_is_refused() {
    let rag = setup_with_short_upload_timeouts().await;
    // The first 100 of 1000 bytes, then nothing, with the connection kept open.
    let chunks = futures_util::stream::iter([Ok::<_, io::Error>(Bytes::from(pdf(100)))])
        .chain(futures_util::stream::pending());
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/rag/books?name=New%20Grimoire.pdf")
        .header("origin", ORIGIN)
        .header("cookie", &rag.dm.cookie)
        .header("content-type", "application/pdf")
        .header("content-length", 1000)
        .body(Body::from_stream(chunks))
        .unwrap();
    let (response, took) = upload_within(&rag, request, IDLE).await;
    assert!(took < ANSWER, "ended by the idle limit: {took:?}");
    assert_error(response, StatusCode::BAD_REQUEST, "invalid_upload").await;
    assert_uploads_work_again(&rag).await;
}
