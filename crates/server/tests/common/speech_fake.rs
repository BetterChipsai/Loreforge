//! A fake speech-to-text service: it answers as `modules/speech-to-text/contract` describes, with
//! the contract's own examples, and does nothing by itself. A test says how far each recording is.

// The fake is an axum app of its own, outside the INV-2 plumbing the bans guard.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::disallowed_types
)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{TestApp, World};

pub const TOKEN: &str = "speech-fixture-token-0123456789abcdef";

pub fn example(name: &str) -> Value {
    let path = format!(
        "{}/../../modules/speech-to-text/contract/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[derive(Debug, Clone)]
pub struct Stored {
    pub bytes: Vec<u8>,
    /// The transcript as the service tells it; none until it was asked for.
    pub transcript: Option<Value>,
}

#[derive(Debug)]
pub struct FakeSpeech {
    pub recordings: Mutex<BTreeMap<String, Stored>>,
    /// Every request, as `METHOD /path`.
    pub calls: Mutex<Vec<String>>,
    /// Answers every upload with this error.
    pub refuses: Mutex<Option<(StatusCode, &'static str)>>,
    /// The contract version it names.
    pub version: Mutex<&'static str>,
    /// Answers everything with 500.
    pub broken: Mutex<bool>,
}

impl FakeSpeech {
    pub fn set(&self, recording: Uuid, transcript: Value) {
        let name = recording.simple().to_string();
        self.recordings.lock().unwrap().get_mut(&name).unwrap().transcript = Some(transcript);
    }

    /// The contract's finished transcript, with these lines: start, end, text.
    pub fn finish(&self, recording: Uuid, lines: &[(i64, i64, &str)]) {
        let mut done = example("transcript.done");
        done["lines"] = lines
            .iter()
            .map(|(start, end, text)| json!({"start_ms": start, "end_ms": end, "text": text}))
            .collect();
        self.set(recording, done);
    }

    pub fn fail(&self, recording: Uuid, error: &str) {
        let mut failed = example("transcript.failed");
        failed["error"] = json!(error);
        self.set(recording, failed);
    }

    pub fn has(&self, recording: Uuid) -> bool {
        self.recordings
            .lock()
            .unwrap()
            .contains_key(&recording.simple().to_string())
    }

    pub fn is_asked(&self, recording: Uuid) -> bool {
        self.recordings
            .lock()
            .unwrap()
            .get(&recording.simple().to_string())
            .is_some_and(|stored| stored.transcript.is_some())
    }

    pub fn count(&self, call: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|made| made.starts_with(call))
            .count()
    }
}

fn error(status: StatusCode, code: &str) -> Response {
    let mut body = example("error");
    body["error"] = json!(code);
    (status, body.to_string()).into_response()
}

fn json(status: StatusCode, body: &Value) -> Response {
    (status, body.to_string()).into_response()
}

async fn answer(State(fake): State<Arc<FakeSpeech>>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    fake.calls
        .lock()
        .unwrap()
        .push(format!("{} {path}", parts.method));
    let version = *fake.version.lock().unwrap();
    let mut response = if *fake.broken.lock().unwrap() {
        error(StatusCode::INTERNAL_SERVER_ERROR, "internal")
    } else if parts.headers.get(header::AUTHORIZATION).map(|v| v.as_bytes())
        != Some(format!("Bearer {TOKEN}").as_bytes())
    {
        error(StatusCode::UNAUTHORIZED, "unauthorized")
    } else {
        let bytes = to_bytes(body, usize::MAX).await;
        let segments: Vec<&str> = path.trim_start_matches("/api/").split('/').collect();
        route(&fake, &parts, &segments, bytes.ok().map(|bytes| bytes.to_vec()))
    };
    response
        .headers_mut()
        .insert("x-speech-contract", HeaderValue::from_static(version));
    response
}

fn route(
    fake: &FakeSpeech,
    parts: &axum::http::request::Parts,
    segments: &[&str],
    body: Option<Vec<u8>>,
) -> Response {
    let mut recordings = fake.recordings.lock().unwrap();
    let Some(body) = body else {
        return error(StatusCode::BAD_REQUEST, "invalid");
    };
    match (&parts.method, segments) {
        (&Method::GET, ["status"]) => json(StatusCode::OK, &example("status")),
        (&Method::GET, ["recordings"]) => {
            let all: Vec<Value> = recordings.keys().map(|id| recording(id)).collect();
            json(StatusCode::OK, &json!({ "recordings": all }))
        }
        (&Method::PUT, ["recordings", id]) => {
            if let Some((status, code)) = *fake.refuses.lock().unwrap() {
                return error(status, code);
            }
            let stored = Stored {
                bytes: body,
                transcript: None,
            };
            recordings.insert((*id).to_owned(), stored);
            json(StatusCode::CREATED, &recording(id))
        }
        (&Method::DELETE, ["recordings", id]) => {
            recordings.remove(*id);
            StatusCode::NO_CONTENT.into_response()
        }
        (_, ["recordings", id, rest]) => {
            let Some(stored) = recordings.get_mut(*id) else {
                return error(StatusCode::NOT_FOUND, "not_found");
            };
            match (&parts.method, *rest) {
                (&Method::PUT, "transcript") => {
                    let mut queued = example("transcript.queued");
                    queued["language"] = serde_json::from_slice::<Value>(&body).unwrap()["language"].clone();
                    stored.transcript = Some(queued.clone());
                    json(StatusCode::ACCEPTED, &queued)
                }
                (&Method::DELETE, "transcript") => {
                    stored.transcript = None;
                    StatusCode::NO_CONTENT.into_response()
                }
                (&Method::GET, "transcript") => match &stored.transcript {
                    Some(transcript) => json(StatusCode::OK, transcript),
                    None => error(StatusCode::NOT_FOUND, "not_found"),
                },
                (&Method::GET, "audio") => sound(&stored.bytes, parts),
                _ => error(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed"),
            }
        }
        _ => error(StatusCode::NOT_FOUND, "not_found"),
    }
}

fn recording(id: &str) -> Value {
    let mut recording = example("recording");
    recording["id"] = json!(id);
    recording
}

/// The sound, or the first bytes of it for `Range: bytes=0-<n>`.
fn sound(bytes: &[u8], parts: &axum::http::request::Parts) -> Response {
    let media_type = (header::CONTENT_TYPE, "audio/ogg");
    let Some(range) = parts.headers.get(header::RANGE) else {
        return ([media_type], bytes.to_vec()).into_response();
    };
    let last: Option<usize> = range
        .to_str()
        .ok()
        .and_then(|range| range.strip_prefix("bytes=0-"))
        .and_then(|last| last.parse().ok());
    match last {
        Some(last) if last < bytes.len() => (
            StatusCode::PARTIAL_CONTENT,
            [
                media_type,
                (header::CONTENT_RANGE, &*format!("bytes 0-{last}/{}", bytes.len())),
            ],
            bytes[..=last].to_vec(),
        )
            .into_response(),
        _ => error(StatusCode::RANGE_NOT_SATISFIABLE, "invalid"),
    }
}

/// Starts the fake on a port of its own.
pub async fn start() -> (Arc<FakeSpeech>, url::Url) {
    let fake = Arc::new(FakeSpeech {
        recordings: Mutex::default(),
        calls: Mutex::default(),
        refuses: Mutex::default(),
        version: Mutex::new("1"),
        broken: Mutex::new(false),
    });
    let app = Router::new().fallback(answer).with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (fake, url.parse().unwrap())
}

/// A world whose speech-to-text module is installed, at a fake.
pub async fn world() -> (World, Arc<FakeSpeech>) {
    let world = World::new().await;
    let (fake, url) = start().await;
    world.app.state.speech.serve_from(url, TOKEN);
    world.app.state.speech.set_poll(Duration::from_millis(20));
    install(&world.app, "installed").await;
    (world, fake)
}

pub async fn install(app: &TestApp, state: &str) {
    let mut tx = app.state.db.write().await.unwrap();
    loreforge_server::repo::modules::set_state(&mut tx, loreforge_server::speech::KEY, state, 1)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    app.state.speech.wake();
}
