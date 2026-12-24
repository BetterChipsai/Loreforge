//! The Ollama provider (`chat::ollama`) against a local fake of Ollama's `/api/chat`: the request
//! it sends, the NDJSON it reads, and every way that can go wrong.

#![allow(clippy::disallowed_methods)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::StreamExt;
use loreforge_domain::accounts::Role;
use loreforge_domain::agents::{AgentScopes, AgentToolSet};
use loreforge_server::agent::{AgentActor, tools_for};
use loreforge_server::chat::ollama::{MAX_LINE, MAX_RESPONSE, OllamaProvider, Timeouts};
use loreforge_server::chat::provider::{
    ChatProvider, ModelError, ModelEvent, ModelMessage, ModelRequest, ModelTool, ModelToolCall, ModelUsage,
    Rejection,
};
use loreforge_server::config::{AssistantSettings, Thinking};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;

const MODEL: &str = "sentinel-model:7b";

/// What the fake sends back, piece by piece.
#[derive(Clone)]
enum Piece {
    Bytes(Vec<u8>),
    Delay(Duration),
    Hang,
}

fn line(value: &Value) -> Piece {
    Piece::Bytes(format!("{value}\n").into_bytes())
}

#[derive(Clone)]
enum Reply {
    Stream(Vec<Piece>),
    Status(u16, &'static str),
    /// Waits before answering at all.
    Slow(Duration),
}

#[derive(Clone)]
struct Fake {
    reply: Arc<Mutex<Reply>>,
    requests: Arc<Mutex<Vec<Value>>>,
    /// Bodies dropped before they finished: the client went away.
    abandoned: Arc<AtomicUsize>,
}

struct Watch {
    abandoned: Arc<AtomicUsize>,
    finished: Arc<AtomicBool>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if !self.finished.load(Ordering::SeqCst) {
            self.abandoned.fetch_add(1, Ordering::SeqCst);
        }
    }
}

async fn chat(State(fake): State<Fake>, body: Bytes) -> Response {
    let request: Value = serde_json::from_slice(&body).expect("the provider sends JSON");
    fake.requests.lock().expect("lock").push(request);
    let reply = fake.reply.lock().expect("lock").clone();
    match reply {
        Reply::Status(status, text) => (StatusCode::from_u16(status).expect("status"), text).into_response(),
        Reply::Slow(delay) => {
            tokio::time::sleep(delay).await;
            StatusCode::OK.into_response()
        }
        Reply::Stream(pieces) => {
            let finished = Arc::new(AtomicBool::new(false));
            let watch = Watch {
                abandoned: Arc::clone(&fake.abandoned),
                finished: Arc::clone(&finished),
            };
            let stream = futures_util::stream::unfold(
                (pieces.into_iter(), watch, finished),
                |(mut pieces, watch, finished)| async move {
                    loop {
                        match pieces.next() {
                            None => {
                                finished.store(true, Ordering::SeqCst);
                                return None;
                            }
                            Some(Piece::Delay(delay)) => tokio::time::sleep(delay).await,
                            Some(Piece::Hang) => std::future::pending::<()>().await,
                            Some(Piece::Bytes(bytes)) => {
                                return Some((
                                    Ok::<_, std::convert::Infallible>(Bytes::from(bytes)),
                                    (pieces, watch, finished),
                                ));
                            }
                        }
                    }
                },
            );
            Body::from_stream(stream).into_response()
        }
    }
}

struct Server {
    fake: Fake,
    url: url::Url,
}

impl Server {
    async fn start(reply: Reply) -> Self {
        let fake = Fake {
            reply: Arc::new(Mutex::new(reply)),
            requests: Arc::default(),
            abandoned: Arc::default(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url =
            url::Url::parse(&format!("http://{}/", listener.local_addr().expect("address"))).expect("url");
        let app = Router::new()
            .route("/api/chat", post(chat))
            .with_state(fake.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
        Self { fake, url }
    }

    fn provider(&self) -> OllamaProvider {
        OllamaProvider::new(&AssistantSettings {
            url: self.url.clone(),
            model: MODEL.to_owned(),
            concurrency: 1,
            turn_timeout: Duration::from_secs(60),
            max_tool_calls: 8,
            num_ctx: 4096,
            think: Thinking::default(),
        })
    }

    fn requests(&self) -> Vec<Value> {
        self.fake.requests.lock().expect("lock").clone()
    }
}

fn request() -> ModelRequest {
    ModelRequest {
        system: "System text.".to_owned(),
        messages: vec![ModelMessage::User("Who is the baker?".to_owned())],
        tools: Vec::new(),
    }
}

/// Everything one round yielded: the events, and the error that ended it, if any.
async fn run(provider: &OllamaProvider, request: ModelRequest) -> (Vec<ModelEvent>, Option<ModelError>) {
    let mut stream = match provider.stream(request).await {
        Ok(stream) => stream,
        Err(err) => return (Vec::new(), Some(err)),
    };
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => events.push(event),
            Err(err) => return (events, Some(err)),
        }
    }
    (events, None)
}

fn chunk(content: &str) -> Value {
    json!({"model": MODEL, "message": {"role": "assistant", "content": content}, "done": false})
}

fn done() -> Value {
    json!({"model": MODEL, "message": {"role": "assistant", "content": ""}, "done": true,
           "done_reason": "stop", "prompt_eval_count": 11, "eval_count": 5, "total_duration": 1})
}

fn call_chunk(name: &str, arguments: Value) -> Value {
    json!({"message": {"role": "assistant", "content": "",
        "tool_calls": [{"function": {"name": name, "arguments": arguments}}]}, "done": false})
}

fn text_of(events: &[ModelEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn the_request_has_the_shape_ollama_expects() {
    let server = Server::start(Reply::Stream(vec![line(&done())])).await;
    let actor = AgentActor {
        token_id: Uuid::nil(),
        user_id: Uuid::nil(),
        role: Role::Player,
        tool_set: AgentToolSet::Full,
        scopes: AgentScopes::read_only(),
        channel: loreforge_server::agent::Channel::Token,
    };
    let tools: Vec<ModelTool> = tools_for(&actor)
        .map(|tool| ModelTool {
            name: tool.name.to_owned(),
            description: tool.description.to_owned(),
            parameters: tool.input_schema(Role::Player),
        })
        .collect();
    assert!(!tools.is_empty());
    let call = ModelToolCall {
        id: Some("call_1".to_owned()),
        name: "search".to_owned(),
        arguments: json!({"query": "baker"}),
    };
    let request = ModelRequest {
        system: "System text.".to_owned(),
        messages: vec![
            ModelMessage::User("Earlier question".to_owned()),
            ModelMessage::Assistant {
                text: "Earlier answer".to_owned(),
                tool_calls: Vec::new(),
            },
            ModelMessage::User("Who is the baker?".to_owned()),
            ModelMessage::Assistant {
                text: String::new(),
                tool_calls: vec![call],
            },
            ModelMessage::Tool {
                call_id: Some("call_1".to_owned()),
                name: "search".to_owned(),
                content: "result text".to_owned(),
            },
        ],
        tools,
    };
    let (events, error) = run(&server.provider(), request).await;
    assert_eq!(error, None);
    assert_eq!(events.len(), 1);

    let sent = &server.requests()[0];
    assert_eq!(sent["model"], MODEL);
    assert_eq!(sent["stream"], true);
    assert_eq!(sent["keep_alive"], "30m");
    assert_eq!(sent["options"]["num_ctx"], 4096);
    assert_eq!(sent["options"]["num_predict"], 1024);
    // The default model thinks unless the host says otherwise (ADR-159).
    assert_eq!(sent["think"], true);
    let messages = sent["messages"].as_array().expect("messages");
    assert_eq!(messages[0], json!({"role": "system", "content": "System text."}));
    assert_eq!(
        messages[1],
        json!({"role": "user", "content": "Earlier question"})
    );
    assert_eq!(
        messages[2],
        json!({"role": "assistant", "content": "Earlier answer"})
    );
    assert_eq!(
        messages[4],
        json!({"role": "assistant", "content": "", "tool_calls": [
            {"function": {"name": "search", "arguments": {"query": "baker"}}}]})
    );
    assert_eq!(
        messages[5],
        json!({"role": "tool", "content": "result text", "tool_name": "search"})
    );
    let offered = sent["tools"].as_array().expect("tools");
    assert!(offered.iter().all(|tool| tool["type"] == "function"));
    assert!(offered.iter().any(|tool| tool["function"]["name"] == "get_page"));
    assert!(
        !sent["tools"].to_string().contains("viewAs"),
        "the player's tool schemas never mention viewAs"
    );
}

#[tokio::test]
async fn tools_are_left_out_when_there_are_none() {
    let server = Server::start(Reply::Stream(vec![line(&done())])).await;
    run(&server.provider(), request()).await;
    assert!(server.requests()[0].get("tools").is_none());
}

#[tokio::test]
async fn text_arrives_as_deltas_then_done_with_usage() {
    let server = Server::start(Reply::Stream(vec![
        line(&chunk("Hel")),
        line(&chunk("lo ")),
        line(&chunk("")),
        line(&chunk("there")),
        line(&done()),
    ]))
    .await;
    let (events, error) = run(&server.provider(), request()).await;
    assert_eq!(error, None);
    assert_eq!(
        events,
        vec![
            ModelEvent::Text("Hel".to_owned()),
            ModelEvent::Text("lo ".to_owned()),
            ModelEvent::Text("there".to_owned()),
            ModelEvent::Done {
                usage: Some(ModelUsage {
                    prompt_tokens: 11,
                    completion_tokens: 5
                })
            },
        ]
    );
}

#[tokio::test]
async fn lines_split_across_chunks_and_blank_lines_are_handled() {
    let whole = format!("{}\n\n{}\n  \n{}\n", chunk("Split"), chunk(" text"), done());
    let bytes = whole.into_bytes();
    let pieces: Vec<Piece> = bytes
        .chunks(7)
        .flat_map(|part| {
            [
                Piece::Bytes(part.to_vec()),
                Piece::Delay(Duration::from_millis(2)),
            ]
        })
        .collect();
    let server = Server::start(Reply::Stream(pieces)).await;
    let (events, error) = run(&server.provider(), request()).await;
    assert_eq!(error, None);
    assert_eq!(text_of(&events), "Split text");
    assert!(matches!(events.last(), Some(ModelEvent::Done { .. })));
}

#[tokio::test]
async fn a_last_line_without_a_newline_still_counts() {
    let server = Server::start(Reply::Stream(vec![
        line(&chunk("A")),
        Piece::Bytes(done().to_string().into_bytes()),
    ]))
    .await;
    let (events, error) = run(&server.provider(), request()).await;
    assert_eq!(error, None);
    assert!(matches!(events.last(), Some(ModelEvent::Done { .. })));
}

#[tokio::test]
async fn tool_calls_in_their_own_chunk_on_the_done_chunk_and_several_at_once() {
    let on_done = json!({"message": {"role": "assistant", "content": "",
        "tool_calls": [{"function": {"name": "whoami", "arguments": {}}}]}, "done": true});
    let two = json!({"message": {"role": "assistant", "content": "", "tool_calls": [
        {"id": "call_a", "function": {"name": "search", "arguments": {"query": "a"}}},
        {"function": {"name": "get_page", "arguments": {"pageId": "p"}}}]}, "done": false});
    let server = Server::start(Reply::Stream(vec![
        line(&call_chunk("list_universes", json!({}))),
        line(&two),
        line(&call_chunk("search", json!({"query": "b"}))),
        line(&on_done),
    ]))
    .await;
    let (events, error) = run(&server.provider(), request()).await;
    assert_eq!(error, None);
    let calls: Vec<(&str, &Value, Option<&str>)> = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ToolCall(call) => Some((call.name.as_str(), &call.arguments, call.id.as_deref())),
            _ => None,
        })
        .collect();
    assert_eq!(
        calls.iter().map(|call| call.0).collect::<Vec<_>>(),
        ["list_universes", "search", "get_page", "search", "whoami"]
    );
    assert_eq!(calls[1].2, Some("call_a"));
    assert_eq!(calls[2].2, None);
    assert_eq!(calls[3].1, &json!({"query": "b"}));
    assert!(matches!(events.last(), Some(ModelEvent::Done { usage: None })));
}

#[tokio::test]
async fn thinking_and_unknown_fields_are_ignored() {
    let noisy = json!({"model": MODEL, "created_at": "now", "mystery": [1, 2],
        "message": {"role": "assistant", "content": "Answer", "thinking": "SECRET REASONING", "images": null},
        "done": false});
    let server = Server::start(Reply::Stream(vec![line(&noisy), line(&done())])).await;
    let (events, error) = run(&server.provider(), request()).await;
    assert_eq!(error, None);
    assert_eq!(text_of(&events), "Answer");
    assert!(!format!("{events:?}").contains("SECRET"));
}

#[tokio::test]
async fn arguments_may_be_an_object_in_a_string_or_missing() {
    let stringy = json!({"message": {"content": "", "tool_calls": [
        {"function": {"name": "search", "arguments": "{\"query\":\"x\"}"}},
        {"function": {"name": "whoami"}},
        {"function": {"name": "list_maps", "arguments": null}}]}, "done": false});
    let server = Server::start(Reply::Stream(vec![line(&stringy), line(&done())])).await;
    let (events, error) = run(&server.provider(), request()).await;
    assert_eq!(error, None);
    let arguments: Vec<&Value> = events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ToolCall(call) => Some(&call.arguments),
            _ => None,
        })
        .collect();
    assert_eq!(arguments, [&json!({"query": "x"}), &json!({}), &json!({})]);
}

#[tokio::test]
async fn arguments_that_are_not_an_object_reach_the_turn_as_they_are() {
    for bad in [json!([1]), json!(7), json!("not json"), json!("[1]"), json!(true)] {
        let server = Server::start(Reply::Stream(vec![
            line(&call_chunk("search", bad.clone())),
            line(&done()),
        ]))
        .await;
        let (events, error) = run(&server.provider(), request()).await;
        assert_eq!(error, None, "{bad}");
        let arguments: Vec<&Value> = events
            .iter()
            .filter_map(|event| match event {
                ModelEvent::ToolCall(call) => Some(&call.arguments),
                _ => None,
            })
            .collect();
        assert_eq!(
            arguments,
            [&bad],
            "the turn, not the provider, answers a bad call"
        );
    }
}

#[tokio::test]
async fn an_error_line_in_the_middle_is_upstream_and_leaks_nothing() {
    let server = Server::start(Reply::Stream(vec![
        line(&chunk("Partial")),
        line(&json!({"error": "model 'sentinel-model:7b' crashed at /secret/path"})),
        line(&done()),
    ]))
    .await;
    let (events, error) = run(&server.provider(), request()).await;
    assert_eq!(error, Some(ModelError::Upstream));
    assert_eq!(text_of(&events), "Partial");
    assert_clean(&format!("{error:?} {}", error.expect("an error")), &server);
}

#[tokio::test]
async fn a_stream_without_done_is_truncated() {
    for pieces in [
        vec![line(&chunk("Cut off"))],
        vec![
            line(&chunk("Cut off")),
            Piece::Bytes(b"{\"message\": {\"con".to_vec()),
        ],
        vec![],
    ] {
        let server = Server::start(Reply::Stream(pieces)).await;
        let (_, error) = run(&server.provider(), request()).await;
        assert!(
            matches!(error, Some(ModelError::Truncated | ModelError::Protocol)),
            "{error:?}"
        );
    }
    let server = Server::start(Reply::Stream(vec![line(&chunk("Cut off"))])).await;
    assert_eq!(
        run(&server.provider(), request()).await.1,
        Some(ModelError::Truncated)
    );
}

#[tokio::test]
async fn http_errors_map_to_rejections() {
    for (status, body, expected) in [
        (404, "model not found", Rejection::ModelMissing),
        (
            400,
            "{\"error\":\"registry.ollama.ai/library/x does not support tools\"}",
            Rejection::NoToolSupport,
        ),
        (400, "bad request", Rejection::Other),
        (500, "boom", Rejection::Other),
        (401, "nope", Rejection::Other),
    ] {
        let server = Server::start(Reply::Status(status, body)).await;
        let (events, error) = run(&server.provider(), request()).await;
        assert!(events.is_empty());
        assert_eq!(error, Some(ModelError::Rejected(expected)), "{status}");
        assert_clean(&format!("{error:?} {}", error.expect("an error")), &server);
    }
}

#[tokio::test]
async fn garbage_and_oversize_lines_are_protocol_errors() {
    let server = Server::start(Reply::Stream(vec![Piece::Bytes(b"this is not json\n".to_vec())])).await;
    assert_eq!(
        run(&server.provider(), request()).await.1,
        Some(ModelError::Protocol)
    );

    let wrong_shape = Piece::Bytes(b"[1, 2, 3]\n".to_vec());
    let server = Server::start(Reply::Stream(vec![wrong_shape])).await;
    assert_eq!(
        run(&server.provider(), request()).await.1,
        Some(ModelError::Protocol)
    );

    // A line over the cap, with and without its newline in sight.
    let huge = format!(
        "{{\"message\":{{\"content\":\"{}\"}}}}\n",
        "x".repeat(MAX_LINE + 10)
    );
    let server = Server::start(Reply::Stream(vec![Piece::Bytes(huge.into_bytes())])).await;
    assert_eq!(
        run(&server.provider(), request()).await.1,
        Some(ModelError::Protocol)
    );
    let endless = Piece::Bytes(vec![b'x'; MAX_LINE + 10]);
    let server = Server::start(Reply::Stream(vec![endless])).await;
    assert_eq!(
        run(&server.provider(), request()).await.1,
        Some(ModelError::Protocol)
    );
}

#[tokio::test]
async fn an_answer_over_the_total_cap_is_a_protocol_error() {
    let small = chunk(&"y".repeat(100_000)).to_string();
    let lines = MAX_RESPONSE / small.len() + 2;
    let pieces: Vec<Piece> = (0..lines)
        .map(|_| Piece::Bytes(format!("{small}\n").into_bytes()))
        .collect();
    let server = Server::start(Reply::Stream(pieces)).await;
    let (events, error) = run(&server.provider(), request()).await;
    assert_eq!(error, Some(ModelError::Protocol));
    assert!(!events.is_empty());
}

#[tokio::test]
async fn silence_before_the_first_byte_and_between_chunks_time_out() {
    let timeouts = Timeouts {
        first_byte: Duration::from_millis(150),
        idle: Duration::from_millis(150),
    };
    let server = Server::start(Reply::Slow(Duration::from_secs(5))).await;
    let (_, error) = run(&server.provider().with_timeouts(timeouts), request()).await;
    assert_eq!(error, Some(ModelError::Timeout));

    let server = Server::start(Reply::Stream(vec![line(&chunk("Starting")), Piece::Hang])).await;
    let (events, error) = run(&server.provider().with_timeouts(timeouts), request()).await;
    assert_eq!(text_of(&events), "Starting");
    assert_eq!(error, Some(ModelError::Timeout));
}

#[tokio::test]
async fn a_server_that_is_not_there_is_unreachable() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = url::Url::parse(&format!("http://{}/", listener.local_addr().expect("address"))).expect("url");
    drop(listener);
    let provider = OllamaProvider::new(&AssistantSettings {
        url,
        model: MODEL.to_owned(),
        concurrency: 1,
        turn_timeout: Duration::from_secs(60),
        max_tool_calls: 8,
        num_ctx: 4096,
        think: Thinking::default(),
    });
    let (_, error) = run(&provider, request()).await;
    assert_eq!(error, Some(ModelError::Unreachable));
    let text = format!("{error:?} {}", error.expect("an error"));
    assert!(!text.contains("127.0.0.1"), "{text}");
    assert!(!text.contains(MODEL));
}

#[tokio::test]
async fn dropping_the_stream_hangs_up() {
    let server = Server::start(Reply::Stream(vec![line(&chunk("One")), Piece::Hang])).await;
    let provider = server.provider();
    let mut stream = provider.stream(request()).await.expect("a stream");
    assert_eq!(
        stream.next().await.expect("an item").expect("an event"),
        ModelEvent::Text("One".to_owned())
    );
    drop(stream);
    for _ in 0..100 {
        if server.fake.abandoned.load(Ordering::SeqCst) > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the fake never saw the client hang up");
}

/// No error text may carry the server's address, the model name or what the server said.
fn assert_clean(text: &str, server: &Server) {
    let address = server.url.host_str().unwrap_or_default();
    for forbidden in [
        address,
        MODEL,
        "sentinel",
        "secret",
        "crashed",
        "boom",
        "does not support",
    ] {
        assert!(!text.contains(forbidden), "{forbidden:?} in {text:?}");
    }
}

#[tokio::test]
async fn an_answer_that_hit_the_length_limit_is_cut_off_not_done() {
    let server = Server::start(Reply::Stream(vec![
        line(&chunk("Half an")),
        line(
            &json!({"model": MODEL, "message": {"role": "assistant", "content": ""}, "done": true,
            "done_reason": "length", "prompt_eval_count": 11, "eval_count": 1024}),
        ),
    ]))
    .await;
    let (events, error) = run(&server.provider(), request()).await;
    assert_eq!(error, Some(ModelError::Truncated));
    assert_eq!(text_of(&events), "Half an");
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelEvent::Done { .. }))
    );
}

/// A log writer that keeps everything written to it.
#[derive(Clone, Default)]
struct LogSink(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogSink {
    type Writer = LogSink;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn the_models_error_text_never_reaches_the_logs() {
    let sink = LogSink::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(sink.clone())
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let quoted = "error parsing tool call: raw=DMONLYSENTINELTEXT";
    let streamed = Server::start(Reply::Stream(vec![line(&json!({ "error": quoted }))])).await;
    let (_, error) = run(&streamed.provider(), request()).await;
    assert_eq!(error, Some(ModelError::Upstream));
    let refused = Server::start(Reply::Status(500, quoted)).await;
    let (_, error) = run(&refused.provider(), request()).await;
    assert!(matches!(error, Some(ModelError::Rejected(_))));
    let logs = String::from_utf8_lossy(&sink.0.lock().expect("log")).into_owned();
    assert!(logs.contains("the language model reported an error"), "{logs}");
    assert!(logs.contains("the language model refused"), "{logs}");
    assert!(!logs.contains("DMONLYSENTINELTEXT"), "{logs}");
}

#[tokio::test]
async fn a_request_bigger_than_the_context_is_never_sent() {
    let server = Server::start(Reply::Stream(vec![line(&done())])).await;
    // The provider is set up for 4096 tokens: its prompt share plus the answer's is 13,312 characters.
    let provider = server.provider();
    let mut huge = request();
    huge.messages = vec![ModelMessage::User("x".repeat(14_000))];
    let (events, error) = run(&provider, huge).await;
    assert!(events.is_empty());
    assert_eq!(error, Some(ModelError::Protocol));
    assert!(
        server.requests().is_empty(),
        "an oversize request reached the model server"
    );
    // One that fits goes through.
    let mut fits = request();
    fits.messages = vec![ModelMessage::User("x".repeat(9_000))];
    let (_, error) = run(&provider, fits).await;
    assert_eq!(error, None);
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn ollama_fails_closed_on_an_oversize_request() {
    let server = Server::start(Reply::Stream(vec![line(&done())])).await;
    // The provider is set up for num_ctx 4096: a request beyond the prompt budget plus the
    // answer's share would have its START (the safety rules) cut by Ollama, so none is sent.
    let limit = loreforge_server::chat::prompt_chars(4096) + 4096;
    let mut big = request();
    big.system = "x".repeat(limit + 1);
    assert_eq!(run(&server.provider(), big).await.1, Some(ModelError::Protocol));
    assert!(
        server.requests().is_empty(),
        "an oversize request reached the model server"
    );
    let mut fits = request();
    fits.system = "x".repeat(limit - 100);
    assert_eq!(run(&server.provider(), fits).await.1, None);
    assert_eq!(server.requests().len(), 1);
}
