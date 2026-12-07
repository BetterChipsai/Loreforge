//! The Claude provider (`chat::cloud`) against a local fake of the API: the request it sends, the
//! events it reads, the errors it maps, and the brakes (ADR-155).

#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::fake_claude::{
    self as fake, FakeClaude, Piece, Reply, SENTINEL_KEY, answer, end, error_body, frame, start, text_block,
    tool_block, tools,
};
use futures_util::StreamExt;
use loreforge_server::chat::cloud::{ClaudeProvider, CloudFile, CloudKey, Timeouts};
use loreforge_server::chat::provider::{
    ChatProvider, ModelError, ModelEvent, ModelMessage, ModelRequest, ModelTool, ModelToolCall, Rejection,
};
use loreforge_server::chat::{CloudError, CloudSpend};
use serde_json::{Value, json};

fn file(model: &str, ceiling: u32) -> CloudFile {
    CloudFile {
        key: CloudKey::new(SENTINEL_KEY),
        hint: "a605".to_owned(),
        model: model.to_owned(),
        include_sourcebooks: false,
        daily_token_ceiling: ceiling,
        acknowledged_at: 1,
    }
}

fn provider(fake: &FakeClaude, model: &str) -> ClaudeProvider {
    ClaudeProvider::serving(&file(model, 2_000_000), fake.base.clone())
}

fn tool(name: &str) -> ModelTool {
    ModelTool {
        name: name.to_owned(),
        description: format!("Does {name}."),
        parameters: json!({"type": "object", "properties": {"id": {"type": "string"}}}),
    }
}

fn request() -> ModelRequest {
    ModelRequest {
        system: "System text.".to_owned(),
        messages: vec![ModelMessage::User("Who is the baker?".to_owned())],
        tools: vec![tool("search"), tool("get_page")],
    }
}

async fn run(provider: &ClaudeProvider, request: ModelRequest) -> (Vec<ModelEvent>, Option<ModelError>) {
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

fn calls(events: &[ModelEvent]) -> Vec<ModelToolCall> {
    events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ToolCall(call) => Some(call.clone()),
            _ => None,
        })
        .collect()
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

/// The second round of a tool loop: the assistant's calls and one result each.
fn next_round(first: &ModelRequest, calls: &[ModelToolCall]) -> ModelRequest {
    let mut request = first.clone();
    request.messages.push(ModelMessage::Assistant {
        text: String::new(),
        tool_calls: calls.to_vec(),
    });
    for call in calls {
        request.messages.push(ModelMessage::Tool {
            call_id: call.id.clone(),
            name: call.name.clone(),
            content: format!("result of {}", call.name),
        });
    }
    request
}

#[tokio::test]
async fn request_has_the_required_headers_and_no_forbidden_fields() {
    for (model, opus) in [
        ("claude-opus-5-5", true),
        ("claude-sonnet-5-5", false),
        ("claude-haiku-5-5", false),
        ("claude-future-9", false),
    ] {
        let fake = FakeClaude::start().await;
        let (_, err) = run(&provider(&fake, model), request()).await;
        assert_eq!(err, None, "{model}");
        let sent = &fake.messages()[0];
        assert_eq!(sent.headers["x-api-key"], SENTINEL_KEY);
        assert_eq!(sent.headers["anthropic-version"], "2026-10-21");
        assert_eq!(sent.headers["content-type"], "application/json");
        assert_eq!(sent.headers.get("anthropic-beta").is_some(), opus, "{model}");
        if opus {
            assert_eq!(sent.headers["anthropic-beta"], "server-side-fallback-2026-07-01");
        }
        let body = &sent.body;
        for forbidden in [
            "temperature",
            "top_p",
            "top_k",
            "thinking",
            "tool_choice",
            "cache_control",
        ] {
            assert!(body.get(forbidden).is_none(), "{model} sent {forbidden}");
        }
        assert!(!sent.raw.contains("budget_tokens"));
        assert_eq!(body["stream"], true);
        assert_eq!(body["model"], model, "the id is sent exactly");
        assert_eq!(body["max_tokens"], 16_384);
        assert_eq!(body["output_config"] == json!({"effort": "medium"}), opus);
        assert_eq!(body["fallbacks"] == json!("default"), opus);
        // The key never enters a body.
        assert!(!sent.raw.contains(SENTINEL_KEY));
    }
}

#[tokio::test]
async fn text_stream_becomes_text_events_then_done_with_all_input_tokens() {
    let fake = FakeClaude::start().await;
    let mut pieces = vec![start(100, 4000, 25)];
    pieces.push(frame("ping", json!({})));
    pieces.extend(text_block(0, &["Hel", "", "lo."]));
    pieces.extend(end("end_turn", 33));
    fake.script(vec![Reply::Stream(pieces)]);
    let (events, err) = run(&provider(&fake, "claude-opus-5-5"), request()).await;
    assert_eq!(err, None);
    assert_eq!(
        events,
        vec![
            ModelEvent::Text("Hel".to_owned()),
            ModelEvent::Text("lo.".to_owned()),
            ModelEvent::Done {
                usage: Some(loreforge_server::chat::provider::ModelUsage {
                    prompt_tokens: 4125,
                    completion_tokens: 33
                })
            },
        ]
    );
}

#[tokio::test]
async fn parallel_tool_calls_come_back_as_one_user_message() {
    let fake = FakeClaude::start().await;
    fake.script(vec![
        tools(
            &[
                ("toolu_1", "search", json!({"query": "baker", "mode": "full"})),
                ("toolu_2", "get_page", json!({"id": "p1"})),
            ],
            None,
        ),
        answer("The baker is Mira."),
    ]);
    let provider = provider(&fake, "claude-sonnet-5-5");
    let (events, err) = run(&provider, request()).await;
    assert_eq!(err, None);
    // The input was cut in the middle across two deltas and still parsed as JSON.
    let made = calls(&events);
    assert_eq!(made.len(), 2);
    assert_eq!(made[0].id.as_deref(), Some("toolu_1"));
    assert_eq!(made[0].arguments, json!({"query": "baker", "mode": "full"}));
    assert_eq!(made[1].arguments, json!({"id": "p1"}));
    let (events, err) = run(&provider, next_round(&request(), &made)).await;
    assert_eq!(err, None);
    assert_eq!(text_of(&events), "The baker is Mira.");
    let second = &fake.messages()[1].body;
    let messages = second["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3, "user, assistant, one user with every result");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[2]["role"], "user");
    let results = messages[2]["content"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["type"], "tool_result");
    assert_eq!(results[0]["tool_use_id"], "toolu_1");
    assert_eq!(results[1]["tool_use_id"], "toolu_2");
    assert!(results[0].get("is_error").is_none());
}

#[tokio::test]
async fn bad_tool_json_is_a_tool_error_not_a_failure() {
    let fake = FakeClaude::start().await;
    let mut pieces = vec![start(10, 0, 0)];
    pieces.extend(tool_block(0, "toolu_1", "search", &["{\"query\": \"ba"]));
    pieces.extend(tool_block(1, "toolu_2", "get_page", &[]));
    pieces.extend(end("tool_use", 5));
    fake.script(vec![Reply::Stream(pieces)]);
    let (events, err) = run(&provider(&fake, "claude-opus-5-5"), request()).await;
    assert_eq!(err, None);
    let made = calls(&events);
    assert_eq!(made[0].arguments, Value::String("{\"query\": \"ba".to_owned()));
    assert_eq!(made[1].arguments, json!({}), "no input at all is an empty object");
    assert!(matches!(events.last(), Some(ModelEvent::Done { .. })));
}

#[tokio::test]
async fn unknown_events_and_blocks_are_ignored() {
    let fake = FakeClaude::start().await;
    let mut pieces = vec![
        start(10, 0, 0),
        frame("something_new", json!({"x": 1})),
        Piece::Bytes(b": a comment\n\n".to_vec()),
        frame(
            "content_block_start",
            json!({"index": 0, "content_block": {"type": "server_tool_use", "id": "s1", "name": "x", "input": {}}}),
        ),
        frame(
            "content_block_delta",
            json!({"index": 0, "delta": {"type": "mystery_delta", "q": 1}}),
        ),
        frame("content_block_stop", json!({"index": 0})),
    ];
    pieces.extend(text_block(1, &["Fine."]));
    pieces.extend(end("end_turn", 5));
    fake.script(vec![Reply::Stream(pieces)]);
    let (events, err) = run(&provider(&fake, "claude-opus-5-5"), request()).await;
    assert_eq!(err, None);
    assert_eq!(text_of(&events), "Fine.");
}

#[tokio::test]
async fn ping_keeps_the_idle_timer_alive() {
    let fake = FakeClaude::start().await;
    let mut pieces = vec![start(10, 0, 0)];
    for _ in 0..4 {
        pieces.push(Piece::Delay(Duration::from_millis(150)));
        pieces.push(frame("ping", json!({})));
    }
    pieces.extend(text_block(0, &["Late."]));
    pieces.extend(end("end_turn", 5));
    fake.script(vec![Reply::Stream(pieces)]);
    let provider = provider(&fake, "claude-opus-5-5").with_timeouts(Timeouts {
        first_byte: Duration::from_secs(5),
        idle: Duration::from_millis(400),
    });
    let (events, err) = run(&provider, request()).await;
    assert_eq!(err, None);
    assert_eq!(text_of(&events), "Late.");
}

#[tokio::test]
async fn a_long_silence_is_a_timeout() {
    let fake = FakeClaude::start().await;
    fake.script(vec![Reply::Stream(vec![start(10, 0, 0), Piece::Hang])]);
    let slow = provider(&fake, "claude-opus-5-5").with_timeouts(Timeouts {
        first_byte: Duration::from_secs(5),
        idle: Duration::from_millis(200),
    });
    assert_eq!(run(&slow, request()).await.1, Some(ModelError::Timeout));
    fake.script(vec![Reply::Slow(Duration::from_secs(5))]);
    let slow = provider(&fake, "claude-opus-5-5").with_timeouts(Timeouts {
        first_byte: Duration::from_millis(200),
        idle: Duration::from_secs(5),
    });
    assert_eq!(run(&slow, request()).await.1, Some(ModelError::Timeout));
}

#[tokio::test]
async fn thinking_and_fallback_blocks_are_replayed_byte_exact_in_the_same_turn() {
    let fake = FakeClaude::start().await;
    let mut pieces = vec![start(10, 0, 0)];
    pieces.extend(fake::thinking_block(0, "Let me look.", "SIG-abc"));
    pieces.push(frame(
        "content_block_start",
        json!({"index": 1, "content_block": {"type": "fallback", "reason": "x", "model": "claude-sonnet-5-5"}}),
    ));
    pieces.push(frame("content_block_stop", json!({"index": 1})));
    pieces.extend(text_block(2, &["Checking. "]));
    pieces.extend(tool_block(3, "toolu_1", "search", &["{\"query\":\"baker\"}"]));
    pieces.extend(end("tool_use", 5));
    fake.script(vec![Reply::Stream(pieces), answer("Done.")]);
    let provider = provider(&fake, "claude-opus-5-5");
    let (events, _) = run(&provider, request()).await;
    let made = calls(&events);
    let (_, err) = run(&provider, next_round(&request(), &made)).await;
    assert_eq!(err, None);
    let sent = &fake.messages()[1].body["messages"][1];
    assert_eq!(sent["role"], "assistant");
    assert_eq!(
        sent["content"],
        json!([
            {"type": "thinking", "thinking": "Let me look.", "signature": "SIG-abc"},
            {"type": "fallback", "reason": "x", "model": "claude-sonnet-5-5"},
            {"type": "text", "text": "Checking. "},
            {"type": "tool_use", "id": "toolu_1", "name": "search", "input": {"query": "baker"}},
        ])
    );
}

#[tokio::test]
async fn earlier_turns_carry_text_only() {
    let fake = FakeClaude::start().await;
    fake.script(vec![answer("Fine.")]);
    let mut request = request();
    request.messages = vec![
        ModelMessage::User("First question".to_owned()),
        ModelMessage::Assistant {
            text: "First answer".to_owned(),
            tool_calls: Vec::new(),
        },
        ModelMessage::User("Second question".to_owned()),
    ];
    let (_, err) = run(&provider(&fake, "claude-opus-5-5"), request).await;
    assert_eq!(err, None);
    let raw = &fake.messages()[0].raw;
    assert!(!raw.contains("thinking") && !raw.contains("signature"));
}

#[tokio::test]
async fn a_signature_400_retries_once_without_thinking() {
    let fake = FakeClaude::start().await;
    let mut pieces = vec![start(10, 0, 0)];
    pieces.extend(fake::thinking_block(0, "Hmm.", "SIG-abc"));
    pieces.extend(tool_block(1, "toolu_1", "search", &["{}"]));
    pieces.extend(end("tool_use", 5));
    fake.script(vec![
        Reply::Stream(pieces),
        Reply::Status(
            400,
            error_body("invalid_request_error", "Invalid `signature` in `thinking` block"),
            vec![],
        ),
        answer("Recovered."),
    ]);
    let provider = provider(&fake, "claude-opus-5-5");
    let (events, _) = run(&provider, request()).await;
    let made = calls(&events);
    let (events, err) = run(&provider, next_round(&request(), &made)).await;
    assert_eq!(err, None);
    assert_eq!(text_of(&events), "Recovered.");
    let sent = fake.messages();
    assert_eq!(sent.len(), 3);
    assert!(sent[1].raw.contains("SIG-abc"));
    assert!(!sent[2].raw.contains("thinking") && !sent[2].raw.contains("SIG-abc"));
    // Another 400 is not retried.
    fake.script(vec![Reply::Status(
        400,
        error_body("invalid_request_error", "nope"),
        vec![],
    )]);
    let (_, err) = run(&provider, next_round(&request(), &made)).await;
    assert_eq!(err, Some(ModelError::Rejected(Rejection::Other)));
    assert_eq!(fake.messages().len(), 4);
}

#[tokio::test]
async fn a_missing_replay_entry_is_a_protocol_error_and_nothing_is_sent() {
    let fake = FakeClaude::start().await;
    let orphan = ModelToolCall {
        id: Some("toolu_unknown".to_owned()),
        name: "search".to_owned(),
        arguments: json!({}),
    };
    let (_, err) = run(
        &provider(&fake, "claude-opus-5-5"),
        next_round(&request(), &[orphan]),
    )
    .await;
    assert_eq!(err, Some(ModelError::Protocol));
    assert!(fake.messages().is_empty());
}

#[tokio::test]
async fn tools_stay_defined_after_the_tool_limit() {
    let fake = FakeClaude::start().await;
    fake.script(vec![
        tools(&[("toolu_1", "search", json!({"query": "x"}))], None),
        answer("Enough."),
    ]);
    let provider = provider(&fake, "claude-opus-5-5");
    let (events, _) = run(&provider, request()).await;
    let mut limit = next_round(&request(), &calls(&events));
    limit.tools.clear();
    let (_, err) = run(&provider, limit).await;
    assert_eq!(err, None);
    let sent = fake.messages();
    assert_eq!(
        sent[0].body["tools"], sent[1].body["tools"],
        "the same tools, byte for byte"
    );
    assert!(sent[1].body.get("tool_choice").is_none());
}

#[tokio::test]
async fn system_and_tools_are_cache_marked_and_byte_stable_across_rounds() {
    let fake = FakeClaude::start().await;
    fake.script(vec![
        tools(&[("toolu_1", "search", json!({"query": "x"}))], None),
        answer("Done."),
    ]);
    let provider = provider(&fake, "claude-opus-5-5");
    let (events, _) = run(&provider, request()).await;
    let _ = run(&provider, next_round(&request(), &calls(&events))).await;
    let sent = fake.messages();
    for round in &sent {
        assert_eq!(
            round.body["system"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        let tools = round.body["tools"].as_array().unwrap();
        assert_eq!(tools[0]["name"], "get_page", "sorted by name");
        assert!(tools[0].get("cache_control").is_none());
        assert_eq!(tools[1]["cache_control"], json!({"type": "ephemeral"}));
    }
    assert_eq!(sent[0].body["system"], sent[1].body["system"]);
    assert_eq!(sent[0].body["tools"], sent[1].body["tools"]);
}

#[tokio::test]
async fn cached_tokens_count_towards_the_prompt() {
    let fake = FakeClaude::start().await;
    let mut pieces = vec![start(5, 9000, 0)];
    pieces.extend(text_block(0, &["ok"]));
    pieces.extend(end("end_turn", 1));
    fake.script(vec![Reply::Stream(pieces)]);
    let (events, _) = run(&provider(&fake, "claude-opus-5-5"), request()).await;
    let Some(ModelEvent::Done { usage: Some(usage) }) = events.last() else {
        panic!("no done");
    };
    assert_eq!(usage.prompt_tokens, 9005, "a cache read still fills the context");
}

#[tokio::test]
async fn max_tokens_is_truncated_and_a_cut_tool_call_is_not_run() {
    let fake = FakeClaude::start().await;
    let mut pieces = vec![start(10, 0, 0)];
    // The tool call never closes: the answer ends on max_tokens.
    pieces.push(frame(
        "content_block_start",
        json!({"index": 0, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "search", "input": {}}}),
    ));
    pieces.push(frame(
        "content_block_delta",
        json!({"index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"query\": \"ba"}}),
    ));
    pieces.extend(end("max_tokens", 16_384));
    fake.script(vec![Reply::Stream(pieces)]);
    let (events, err) = run(&provider(&fake, "claude-opus-5-5"), request()).await;
    assert_eq!(err, Some(ModelError::Truncated));
    assert!(calls(&events).is_empty());
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ModelEvent::Done { .. }))
    );
}

#[tokio::test]
async fn refusal_after_partial_text_ends_the_turn() {
    let fake = FakeClaude::start().await;
    let mut pieces = vec![start(10, 0, 0)];
    pieces.extend(text_block(0, &["I can"]));
    pieces.extend(end("refusal", 3));
    fake.script(vec![Reply::Stream(pieces)]);
    let (events, err) = run(&provider(&fake, "claude-opus-5-5"), request()).await;
    assert_eq!(text_of(&events), "I can", "the text that arrived was passed on");
    assert_eq!(err, Some(ModelError::Rejected(Rejection::Refused)));
}

#[tokio::test]
async fn mid_stream_error_event_is_upstream_and_pause_turn_is_protocol() {
    let fake = FakeClaude::start().await;
    let mut pieces = vec![start(10, 0, 0)];
    pieces.extend(text_block(0, &["Part"]));
    pieces.push(frame(
        "error",
        json!({"error": {"type": "overloaded_error", "message": "SENTINEL-MESSAGE"}}),
    ));
    fake.script(vec![Reply::Stream(pieces)]);
    let provider = provider(&fake, "claude-opus-5-5");
    assert_eq!(run(&provider, request()).await.1, Some(ModelError::Upstream));
    let mut pieces = vec![start(10, 0, 0)];
    pieces.extend(end("pause_turn", 1));
    fake.script(vec![Reply::Stream(pieces)]);
    assert_eq!(run(&provider, request()).await.1, Some(ModelError::Protocol));
    // The stream ends with no stop at all.
    fake.script(vec![Reply::Stream(vec![start(10, 0, 0)])]);
    assert_eq!(run(&provider, request()).await.1, Some(ModelError::Truncated));
}

#[tokio::test]
async fn http_errors_map_and_set_the_card_state_without_keeping_text() {
    let spend = Arc::new(CloudSpend::default());
    for (code, expected, card) in [
        (
            401,
            ModelError::Rejected(Rejection::Credentials),
            Some(CloudError::KeyRejected),
        ),
        (
            403,
            ModelError::Rejected(Rejection::Credentials),
            Some(CloudError::KeyRejected),
        ),
        (
            404,
            ModelError::Rejected(Rejection::ModelMissing),
            Some(CloudError::ModelNotFound),
        ),
        (400, ModelError::Rejected(Rejection::Other), None),
        (413, ModelError::Rejected(Rejection::Other), None),
        (
            429,
            ModelError::Rejected(Rejection::RateLimited),
            Some(CloudError::RateLimited),
        ),
        (500, ModelError::Upstream, None),
        (529, ModelError::Upstream, None),
    ] {
        let fake = FakeClaude::start().await;
        fake.fallback(Reply::Status(
            code,
            error_body("some_error", &format!("echo {SENTINEL_KEY}")),
            vec![("retry-after".to_owned(), "30".to_owned())],
        ));
        let provider = provider(&fake, "claude-opus-5-5").with_spend(Arc::clone(&spend));
        spend.clear_error();
        let (events, err) = run(&provider, request()).await;
        assert!(events.is_empty());
        assert_eq!(err, Some(expected), "{code}");
        assert_eq!(provider.last_error(), card, "{code}");
        assert_eq!(fake.messages().len(), 1, "{code} is not retried");
        let shown = format!("{:?}", err.unwrap());
        assert!(!shown.contains("SENTINEL"), "no upstream text in the error");
    }
    // A refused answer left nothing set aside.
    assert_eq!(spend.tokens_today(loreforge_server::clock::now_ms()), 0);
}

#[tokio::test]
async fn daily_ceiling_rejects_with_budget() {
    let fake = FakeClaude::start().await;
    let mut big = vec![start(30_000, 0, 0)];
    big.extend(text_block(0, &["ok"]));
    big.extend(end("end_turn", 10));
    fake.fallback(Reply::Stream(big));
    let spend = Arc::new(CloudSpend::default());
    // The estimate alone (16,384 output tokens) is more than this ceiling.
    let small = ClaudeProvider::serving(&file("claude-opus-5-5", 50_000), fake.base.clone())
        .with_spend(Arc::clone(&spend));
    let mut spent = 0;
    loop {
        let (_, err) = run(&small, request()).await;
        match err {
            None => spent += 1,
            Some(err) => {
                assert_eq!(err, ModelError::Rejected(Rejection::Budget));
                break;
            }
        }
        assert!(spent < 100, "the ceiling never came");
    }
    assert!(spent >= 1);
    assert_eq!(spend.last_error(), Some(CloudError::OverCeiling));
    assert_eq!(fake.messages().len(), spent, "the refused call sent nothing");
}

#[tokio::test]
async fn usage_replaces_the_estimate() {
    let fake = FakeClaude::start().await;
    let spend = Arc::new(CloudSpend::default());
    let provider = provider(&fake, "claude-opus-5-5").with_spend(Arc::clone(&spend));
    let (_, err) = run(&provider, request()).await;
    assert_eq!(err, None);
    // The fake's answer used 100 in and 10 out.
    assert_eq!(spend.tokens_today(loreforge_server::clock::now_ms()), 110);
}

#[tokio::test]
async fn redirect_is_not_followed_and_the_key_is_not_sent_to_the_target() {
    let target = FakeClaude::start().await;
    let origin = FakeClaude::start().await;
    origin.fallback(Reply::Status(
        307,
        String::new(),
        vec![("location".to_owned(), format!("{}v1/messages", target.base))],
    ));
    let (_, err) = run(&provider(&origin, "claude-opus-5-5"), request()).await;
    assert_eq!(err, Some(ModelError::Rejected(Rejection::Other)));
    assert!(
        target.requests().is_empty(),
        "nothing reached the redirect target"
    );
}

#[tokio::test]
async fn production_talks_to_the_real_endpoint_and_honours_the_proxy() {
    let provider = ClaudeProvider::new(&file("claude-opus-5-5", 2_000_000));
    assert_eq!(
        provider.messages_url().as_str(),
        "https://api.anthropic.com/v1/messages"
    );
    assert!(provider.honours_proxy());
}

#[tokio::test]
async fn revoke_ends_a_running_stream_and_a_revoked_provider_sends_nothing() {
    let fake = FakeClaude::start().await;
    let mut pieces = vec![start(10, 0, 0)];
    pieces.extend(text_block(0, &["Begin"]));
    pieces.push(Piece::Hang);
    fake.script(vec![Reply::Stream(pieces)]);
    let provider = Arc::new(provider(&fake, "claude-opus-5-5"));
    let mut stream = provider.stream(request()).await.unwrap();
    assert!(matches!(stream.next().await, Some(Ok(ModelEvent::Text(_)))));
    let waiting = tokio::spawn(async move { stream.next().await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    provider.revoke();
    let item = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(item, Some(Err(ModelError::Unreachable))));
    let before = fake.messages().len();
    assert_eq!(run(&provider, request()).await.1, Some(ModelError::Unreachable));
    assert_eq!(fake.messages().len(), before, "nothing is sent after the revoke");
}

#[tokio::test]
async fn check_asks_for_the_model_and_maps_the_answer() {
    let fake = FakeClaude::start().await;
    let provider = provider(&fake, "claude-sonnet-5-5");
    let ok = provider.check().await;
    assert!(ok.ok);
    assert_eq!(ok.max_input_tokens, Some(1_000_000));
    let sent = &fake.requests()[0];
    assert_eq!(sent.path, "/v1/models/claude-sonnet-5-5");
    assert_eq!(sent.headers["x-api-key"], SENTINEL_KEY);
    for (code, state) in [
        (401, loreforge_domain::assistant::AssistantCloudState::KeyRejected),
        (
            404,
            loreforge_domain::assistant::AssistantCloudState::ModelNotFound,
        ),
        (429, loreforge_domain::assistant::AssistantCloudState::RateLimited),
        (500, loreforge_domain::assistant::AssistantCloudState::Off),
    ] {
        fake.models_answer(code, json!({"error": {"message": SENTINEL_KEY}}));
        let result = provider.check().await;
        assert!(!result.ok);
        assert_eq!(result.state, state, "{code}");
    }
    assert!(
        fake.messages().is_empty(),
        "a check sends no message and spends no tokens"
    );
}

/// A `dev-tools` build connects the cloud model where `LOREFORGE_DEV_CLOUD_URL` says, and says so;
/// a release build never reads the variable.
#[test]
fn only_a_development_build_reads_the_development_cloud_url() {
    use common::process::{Server, serve_command};

    for (value, says) in [
        (
            "http://127.0.0.1:1",
            "the cloud model connects to a development address, not the Claude API (LOREFORGE_DEV_CLOUD_URL)",
        ),
        (
            "not an address",
            "LOREFORGE_DEV_CLOUD_URL can't be used, so the cloud model is not reachable",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut command = serve_command(dir.path());
        command.env("LOREFORGE_DEV_CLOUD_URL", value);
        let mut server = Server::start_with(command);
        let log = server.log();
        if cfg!(feature = "dev-tools") {
            assert!(log.contains(says), "{log}");
        } else {
            assert!(
                !log.contains("LOREFORGE_DEV_CLOUD_URL") && !log.contains("development address"),
                "{log}"
            );
        }
    }
}
