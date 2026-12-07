//! A fake of the Claude API for tests (ADR-155): `POST /v1/messages` answers a script of
//! server-sent events, `GET /v1/models/{id}` answers a set status. Every request is recorded with
//! its headers and body, so a test can read exactly what left the server.

#![allow(dead_code, clippy::unwrap_used, clippy::disallowed_methods)]

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// The key tests save: recognizable in any output.
pub const SENTINEL_KEY: &str = "sk-ant-SENTINEL-4f9c2e71d8b3a605";

/// What the fake sends back, piece by piece.
#[derive(Clone)]
pub enum Piece {
    Bytes(Vec<u8>),
    Delay(Duration),
    Hang,
}

#[derive(Clone)]
pub enum Reply {
    /// A 200 answer made of these pieces.
    Stream(Vec<Piece>),
    /// An error answer with a body, and extra headers.
    Status(u16, String, Vec<(String, String)>),
    /// Waits, then answers 200 with nothing.
    Slow(Duration),
}

/// One request as the fake saw it.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: Value,
    pub raw: String,
}

struct Inner {
    script: Mutex<VecDeque<Reply>>,
    fallback: Mutex<Reply>,
    requests: Mutex<Vec<Recorded>>,
    models: Mutex<(u16, Value)>,
    abandoned: AtomicUsize,
}

#[derive(Clone)]
pub struct FakeClaude {
    inner: Arc<Inner>,
    pub base: url::Url,
}

struct Watch {
    inner: Arc<Inner>,
    done: bool,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if !self.done {
            self.inner.abandoned.fetch_add(1, Ordering::SeqCst);
        }
    }
}

async fn messages(State(inner): State<Arc<Inner>>, headers: HeaderMap, body: Bytes) -> Response {
    let raw = String::from_utf8_lossy(&body).into_owned();
    inner.requests.lock().unwrap().push(Recorded {
        path: "/v1/messages".to_owned(),
        headers: header_map(&headers),
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        raw,
    });
    let reply = inner
        .script
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| inner.fallback.lock().unwrap().clone());
    match reply {
        Reply::Status(code, text, extra) => {
            let mut response = (StatusCode::from_u16(code).unwrap(), text).into_response();
            for (name, value) in extra {
                response.headers_mut().insert(
                    axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                    value.parse().unwrap(),
                );
            }
            response
        }
        Reply::Slow(delay) => {
            tokio::time::sleep(delay).await;
            StatusCode::OK.into_response()
        }
        Reply::Stream(pieces) => {
            let watch = Watch {
                inner: Arc::clone(&inner),
                done: false,
            };
            let stream = futures_util::stream::unfold(
                (pieces.into_iter(), watch),
                |(mut pieces, mut watch)| async move {
                    #[allow(unused_assignments)]
                    loop {
                        match pieces.next() {
                            None => {
                                watch.done = true;
                                return None;
                            }
                            Some(Piece::Delay(delay)) => tokio::time::sleep(delay).await,
                            Some(Piece::Hang) => std::future::pending::<()>().await,
                            Some(Piece::Bytes(bytes)) => {
                                return Some((
                                    Ok::<_, std::convert::Infallible>(Bytes::from(bytes)),
                                    (pieces, watch),
                                ));
                            }
                        }
                    }
                },
            );
            let mut response = Response::new(Body::from_stream(stream));
            response
                .headers_mut()
                .insert("content-type", "text/event-stream".parse().unwrap());
            response
        }
    }
}

async fn model(State(inner): State<Arc<Inner>>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    inner.requests.lock().unwrap().push(Recorded {
        path: format!("/v1/models/{id}"),
        headers: header_map(&headers),
        body: Value::Null,
        raw: String::new(),
    });
    let (code, body) = inner.models.lock().unwrap().clone();
    (StatusCode::from_u16(code).unwrap(), axum::Json(body)).into_response()
}

fn header_map(headers: &HeaderMap) -> HashMap<String, String> {
    headers
        .iter()
        .map(|(name, value)| (name.as_str().to_owned(), value.to_str().unwrap_or("").to_owned()))
        .collect()
}

impl FakeClaude {
    /// Starts the fake. With nothing scripted it answers "Hello." and ends the turn.
    pub async fn start() -> Self {
        let inner = Arc::new(Inner {
            script: Mutex::default(),
            fallback: Mutex::new(answer("Hello.")),
            requests: Mutex::default(),
            models: Mutex::new((
                200,
                json!({"id": "x", "max_input_tokens": 1_000_000, "max_tokens": 128_000}),
            )),
            abandoned: AtomicUsize::new(0),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = url::Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let app = Router::new()
            .route("/v1/messages", post(messages))
            .route("/v1/models/{id}", get(model))
            .with_state(Arc::clone(&inner));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { inner, base }
    }

    /// The next answers, one per request, then the fallback.
    pub fn script(&self, replies: Vec<Reply>) {
        *self.inner.script.lock().unwrap() = replies.into();
    }

    pub fn fallback(&self, reply: Reply) {
        *self.inner.fallback.lock().unwrap() = reply;
    }

    pub fn models_answer(&self, code: u16, body: Value) {
        *self.inner.models.lock().unwrap() = (code, body);
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.inner.requests.lock().unwrap().clone()
    }

    /// Only the answers' requests (not model lookups).
    pub fn messages(&self) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|request| request.path == "/v1/messages")
            .collect()
    }

    /// Streams that were dropped before they ended: the client went away.
    pub fn abandoned(&self) -> usize {
        self.inner.abandoned.load(Ordering::SeqCst)
    }

    /// Everything the fake received, as one string: bodies and headers (to look for a leak).
    pub fn everything_received(&self) -> String {
        self.requests()
            .iter()
            .map(|request| format!("{} {:?} {}", request.path, request.headers, request.raw))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

// ---- building answers ---------------------------------------------------------------------------

/// One event: `event: <type>` and its JSON.
pub fn frame(kind: &str, data: Value) -> Piece {
    let mut data = data;
    data["type"] = json!(kind);
    Piece::Bytes(format!("event: {kind}\ndata: {data}\n\n").into_bytes())
}

pub fn start(input: u64, cache_read: u64, cache_creation: u64) -> Piece {
    frame(
        "message_start",
        json!({"message": {"id": "msg_1", "role": "assistant", "content": [], "usage": {
            "input_tokens": input, "cache_read_input_tokens": cache_read,
            "cache_creation_input_tokens": cache_creation, "output_tokens": 1}}}),
    )
}

pub fn text_block(index: u64, parts: &[&str]) -> Vec<Piece> {
    let mut pieces = vec![frame(
        "content_block_start",
        json!({"index": index, "content_block": {"type": "text", "text": ""}}),
    )];
    for part in parts {
        pieces.push(frame(
            "content_block_delta",
            json!({"index": index, "delta": {"type": "text_delta", "text": part}}),
        ));
    }
    pieces.push(frame("content_block_stop", json!({"index": index})));
    pieces
}

pub fn thinking_block(index: u64, thinking: &str, signature: &str) -> Vec<Piece> {
    vec![
        frame(
            "content_block_start",
            json!({"index": index, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
        ),
        frame(
            "content_block_delta",
            json!({"index": index, "delta": {"type": "thinking_delta", "thinking": thinking}}),
        ),
        frame(
            "content_block_delta",
            json!({"index": index, "delta": {"type": "signature_delta", "signature": signature}}),
        ),
        frame("content_block_stop", json!({"index": index})),
    ]
}

pub fn tool_block(index: u64, id: &str, name: &str, json_parts: &[&str]) -> Vec<Piece> {
    let mut pieces = vec![frame(
        "content_block_start",
        json!({"index": index, "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}}}),
    )];
    for part in json_parts {
        pieces.push(frame(
            "content_block_delta",
            json!({"index": index, "delta": {"type": "input_json_delta", "partial_json": part}}),
        ));
    }
    pieces.push(frame("content_block_stop", json!({"index": index})));
    pieces
}

pub fn end(stop_reason: &str, output: u64) -> Vec<Piece> {
    vec![
        frame(
            "message_delta",
            json!({"delta": {"stop_reason": stop_reason}, "usage": {"output_tokens": output}}),
        ),
        frame("message_stop", json!({})),
    ]
}

/// A plain text answer.
pub fn answer(text: &str) -> Reply {
    let mut pieces = vec![start(100, 0, 0)];
    pieces.extend(text_block(0, &[text]));
    pieces.extend(end("end_turn", 10));
    Reply::Stream(pieces)
}

/// A round of tool calls `(id, name, arguments)`, with a thinking block before them when
/// `thinking` is set.
pub fn tools(calls: &[(&str, &str, Value)], thinking: Option<(&str, &str)>) -> Reply {
    let mut pieces = vec![start(100, 0, 0)];
    let mut index = 0;
    if let Some((text, signature)) = thinking {
        pieces.extend(thinking_block(index, text, signature));
        index += 1;
    }
    for (id, name, arguments) in calls {
        let text = arguments.to_string();
        let (first, second) = text.split_at(text.len() / 2);
        pieces.extend(tool_block(index, id, name, &[first, second]));
        index += 1;
    }
    pieces.extend(end("tool_use", 20));
    Reply::Stream(pieces)
}

pub fn error_body(kind: &str, message: &str) -> String {
    json!({"type": "error", "error": {"type": kind, "message": message}}).to_string()
}
