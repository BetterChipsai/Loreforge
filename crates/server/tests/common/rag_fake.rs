//! A fake Sourcebooks service for the agent-tool and chat tests (ADR-154), built from the contract
//! fixtures in `modules/dnd-rag/contract/`. It is a self-contained copy of the small part of the
//! fake in `tests/rag.rs` these tests need (that file is not shared on purpose: the Sourcebooks
//! work changes it independently), plus the knobs below.
//!
//! Message routing is by substring: `which` answers the clarifying roll, `roll` a roll, `suggest`
//! suggestions, anything else an answer. Lookups by `q`: `ash` is a disambiguation, `grskvel` is
//! not found, `swim` is a field, anything else a statblock.

#![cfg(feature = "rag")]
#![allow(dead_code, clippy::unwrap_used, clippy::disallowed_methods)]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::TestApp;

pub const TOKEN: &str = "fixture-token-0123456789abcdef-0123456789";
pub const ENTITY: &str = "example-bestiary-a34e3167-creature-ash-wyrmling-p12";

pub fn fixture_json(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../modules/dnd-rag/contract")
        .join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|err| panic!("reading {}: {err}", path.display()));
    serde_json::from_slice(&bytes).unwrap()
}

#[derive(Debug, Clone)]
pub struct Call {
    pub method: Method,
    pub path: String,
    pub query: Option<String>,
    pub headers: HeaderMap,
    pub body: Option<Vec<u8>>,
}

impl Call {
    pub fn json(&self) -> Value {
        serde_json::from_slice(self.body.as_deref().unwrap_or_default()).unwrap_or_default()
    }
}

#[derive(Default)]
pub struct Fake {
    calls: Mutex<Vec<Call>>,
    /// Answer every request with 401.
    pub unauthorized: Mutex<bool>,
    /// Hold chat answers until notified.
    pub hold_chat: Mutex<Option<Arc<Notify>>>,
    /// Chat requests the fake has answered.
    pub chats_answered: Mutex<usize>,
    /// Answer requests whose path starts with the prefix with this status.
    pub fail: Mutex<Vec<(String, StatusCode)>>,
    /// Answer the next request with this method and path prefix with this status, once.
    pub fail_once: Mutex<Vec<(Method, String, StatusCode)>>,
    /// Sleep this long before answering a chat.
    pub slow_chat: Mutex<Option<Duration>>,
    /// Make the entity's text this long.
    pub entity_text_len: Mutex<Option<usize>>,
    /// Rename every entity this.
    pub entity_name: Mutex<Option<String>>,
}

impl Fake {
    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    pub fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }

    pub fn calls_to(&self, path_prefix: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| call.path.starts_with(path_prefix))
            .collect()
    }

    /// The sessions the service was told to forget, in order.
    pub fn forgotten(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|call| call.method == Method::DELETE)
            .filter_map(|call| call.path.rsplit('/').next().map(str::to_owned))
            .collect()
    }

    /// The session ids of the chat requests, in order.
    pub fn chat_sessions(&self) -> Vec<String> {
        self.calls_to("/api/chat")
            .into_iter()
            .filter(|call| call.method == Method::POST)
            .map(|call| call.json()["session_id"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    /// Fails requests under `prefix` with `status` from now on.
    pub fn fail_with(&self, prefix: &str, status: StatusCode) {
        self.fail.lock().unwrap().push((prefix.to_owned(), status));
    }

    /// Polls until `check` holds for the calls so far (a spawned forget needs time).
    pub async fn wait_for(&self, check: impl Fn(&[Call]) -> bool, within: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + within;
        loop {
            if check(&self.calls.lock().unwrap()) {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Waits for the chat request number `n` (1-based) to reach the service.
    pub async fn wait_for_chats(&self, n: usize) {
        let reached = self
            .wait_for(
                |calls| {
                    calls
                        .iter()
                        .filter(|c| c.method == Method::POST && c.path == "/api/chat")
                        .count()
                        >= n
                },
                Duration::from_secs(5),
            )
            .await;
        assert!(reached, "the chat never reached the service");
    }
}

fn json_response(status: StatusCode, body: &Value) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, HeaderValue::from_static("application/json"))],
        serde_json::to_vec(body).unwrap(),
    )
        .into_response()
}

fn error(status: StatusCode, code: &str) -> Response {
    json_response(status, &json!({"error": code, "message": "A fake error."}))
}

async fn serve(State(fake): State<Arc<Fake>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let query = parts.uri.query().map(str::to_owned);
    let body = axum::body::to_bytes(body, usize::MAX)
        .await
        .ok()
        .map(|bytes| bytes.to_vec());
    fake.calls.lock().unwrap().push(Call {
        method: parts.method.clone(),
        path: path.clone(),
        query: query.clone(),
        headers: parts.headers.clone(),
        body: body.clone(),
    });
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
    let once = {
        let mut once = fake.fail_once.lock().unwrap();
        once.iter()
            .position(|(m, prefix, _)| *m == parts.method && path.starts_with(prefix.as_str()))
            .map(|i| once.remove(i).2)
    };
    if let Some(status) = once {
        return error(status, "unavailable");
    }
    let failing = fake
        .fail
        .lock()
        .unwrap()
        .iter()
        .find(|(prefix, _)| path.starts_with(prefix.as_str()))
        .map(|(_, status)| *status);
    if let Some(status) = failing {
        return error(
            status,
            if status == StatusCode::TOO_MANY_REQUESTS {
                "busy"
            } else {
                "unavailable"
            },
        );
    }
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let query = query.unwrap_or_default();
    let ok = |name: &str| json_response(StatusCode::OK, &fixture_json(name));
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
        ("GET", ["api", "entities", "missing-entity"]) => error(StatusCode::NOT_FOUND, "not_found"),
        ("GET", ["api", "entities", _]) => {
            let mut entity = fixture_json("entity.json");
            if let Some(len) = *fake.entity_text_len.lock().unwrap() {
                entity["text"] = json!("x".repeat(len));
            }
            if let Some(name) = fake.entity_name.lock().unwrap().clone() {
                entity["entity"]["name"] = json!(name);
            }
            json_response(StatusCode::OK, &entity)
        }
        ("POST", ["api", "chat"]) => {
            let request: Value = serde_json::from_slice(&body.unwrap_or_default()).unwrap_or_default();
            let hold = fake.hold_chat.lock().unwrap().clone();
            if let Some(hold) = hold {
                hold.notified().await;
            }
            let slow = *fake.slow_chat.lock().unwrap();
            if let Some(slow) = slow {
                tokio::time::sleep(slow).await;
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
            *fake.chats_answered.lock().unwrap() += 1;
            json_response(StatusCode::OK, &fixture_json(name))
        }
        ("DELETE", ["api", "chat", "sessions", _]) => StatusCode::NO_CONTENT.into_response(),
        _ => error(StatusCode::NOT_FOUND, "not_found"),
    }
}

/// Starts the fake on a free local port and returns its URL.
pub async fn start(fake: Arc<Fake>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new().fallback(serve).with_state(fake);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{address}")
}

/// A fake service and the environment that points an app at it.
pub async fn fake_env() -> (Arc<Fake>, Vec<(&'static str, String)>) {
    let fake = Arc::new(Fake::default());
    let url = start(fake.clone()).await;
    (fake, vec![("RAG_URL", url), ("RAG_TOKEN", TOKEN.to_owned())])
}

/// An app configured for a fake service.
pub async fn app_with_fake(extra: &[(&str, &str)]) -> (TestApp, Arc<Fake>) {
    let (fake, env) = fake_env().await;
    let mut pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    pairs.extend_from_slice(extra);
    (TestApp::with_env(&pairs).await, fake)
}

/// Hand-written calls that cover every property, bound and option of the Sourcebooks tools, for the
/// sweep in `canary_guard.rs` and for `mcp_sourcebooks.rs`.
pub fn sourcebooks_calls() -> Vec<(&'static str, Value)> {
    vec![
        ("lookup_rules", json!({"q": "a"})),
        ("lookup_rules", json!({"q": "a".repeat(200)})),
        ("lookup_rules", json!({"q": "ash", "pick": 1})),
        ("lookup_rules", json!({"q": "ash", "pick": 10})),
        ("lookup_rules", json!({"q": "ash wyrmling swim speed"})),
        ("get_rules_entity", json!({"id": ENTITY})),
        ("get_rules_entity", json!({"id": "a"})),
        ("get_rules_entity", json!({"id": format!("a{}", "b".repeat(199))})),
        ("ask_sourcebooks", json!({"message": "m"})),
        ("ask_sourcebooks", json!({"message": "m".repeat(2000)})),
        ("ask_sourcebooks", json!({"message": "what does it do?"})),
    ]
}

/// The id of the user named `username`.
pub async fn owner_id(app: &TestApp, username: &str) -> uuid::Uuid {
    sqlx::query_scalar::<_, uuid::Uuid>("SELECT id FROM users WHERE username = ?")
        .bind(username)
        .fetch_one(&app.db.reader)
        .await
        .unwrap()
}
