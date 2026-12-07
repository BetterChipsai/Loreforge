//! Helpers for the assistant chat's tests (ADR-149): conversations through the real endpoints and
//! the answer stream read frame by frame, with the framing checked strictly.

#![allow(dead_code, clippy::unwrap_used)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Response, StatusCode};
use http_body_util::BodyExt;
use loreforge_server::chat::fake::ScriptedModel;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Actor, TestApp, World, body_json};

/// One frame of the answer stream.
#[derive(Debug, Clone)]
pub struct SseEvent {
    pub name: String,
    pub data: Value,
    /// The frame exactly as sent.
    pub raw: String,
}

impl SseEvent {
    pub fn is(&self, name: &str) -> bool {
        self.name == name
    }
}

/// Reads a whole stream and checks the grammar: every frame is `event: <type>\ndata: <json>\n\n`
/// (or a comment line), the `event:` name equals the data's `type`, and the terminal event is last.
pub async fn collect(response: Response<Body>) -> Vec<SseEvent> {
    let mut body = response.into_body();
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
        if let Ok(data) = frame.unwrap().into_data() {
            bytes.extend_from_slice(&data);
        }
    }
    parse(&String::from_utf8(bytes).expect("the stream is UTF-8"))
}

pub fn parse(text: &str) -> Vec<SseEvent> {
    assert!(
        text.is_empty() || text.ends_with("\n\n"),
        "a frame is cut: {text:?}"
    );
    let mut events = Vec::new();
    for block in text.split("\n\n").filter(|block| !block.is_empty()) {
        if block.starts_with(':') {
            assert_eq!(block, ": ping");
            continue;
        }
        let lines: Vec<&str> = block.split('\n').collect();
        assert_eq!(lines.len(), 2, "a frame is two lines: {block:?}");
        let name = lines[0].strip_prefix("event: ").expect("event line");
        let data = lines[1].strip_prefix("data: ").expect("data line");
        let data: Value = serde_json::from_str(data).expect("data is JSON");
        assert_eq!(data["type"], name, "the event name is the data's type");
        events.push(SseEvent {
            name: name.to_owned(),
            data,
            raw: block.to_owned(),
        });
    }
    if let Some(position) = events.iter().position(|e| e.is("done") || e.is("error")) {
        assert_eq!(position, events.len() - 1, "nothing follows the terminal event");
    }
    events
}

pub fn names(events: &[SseEvent]) -> Vec<&str> {
    events.iter().map(|e| e.name.as_str()).collect()
}

/// The text of all deltas, joined.
pub fn answer(events: &[SseEvent]) -> String {
    events
        .iter()
        .filter(|e| e.is("delta"))
        .map(|e| e.data["text"].as_str().unwrap())
        .collect()
}

/// Reads a stream event by event, so a test can act in the middle of an answer.
pub struct EventReader {
    body: Body,
    buffer: String,
}

impl EventReader {
    pub fn new(response: Response<Body>) -> Self {
        Self {
            body: response.into_body(),
            buffer: String::new(),
        }
    }

    /// The next event, or `None` when the stream has ended.
    pub async fn next(&mut self) -> Option<SseEvent> {
        loop {
            if let Some(end) = self.buffer.find("\n\n") {
                let block: String = self.buffer.drain(..end + 2).collect();
                let mut events = parse(&block);
                if let Some(event) = events.pop() {
                    return Some(event);
                }
                continue;
            }
            let frame = tokio::time::timeout(std::time::Duration::from_secs(20), self.body.frame())
                .await
                .expect("the stream stalled")?;
            if let Ok(data) = frame.unwrap().into_data() {
                self.buffer.push_str(std::str::from_utf8(&data).unwrap());
            }
        }
    }

    /// Everything that is left, to the end.
    pub async fn rest(mut self) -> Vec<SseEvent> {
        let mut events = Vec::new();
        while let Some(event) = self.next().await {
            events.push(event);
        }
        events
    }
}

/// Polls until `check` holds (a turn finishing in the background), for at most five seconds.
pub async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    for _ in 0..250 {
        if check().await {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for: {what}");
}

/// A response whose body is the raw stream text, for byte-level assertions.
pub async fn body_text(response: Response<Body>) -> String {
    String::from_utf8(super::body_bytes(response).await).unwrap()
}

impl TestApp {
    async fn chat_call(
        &self,
        method: Method,
        uri: String,
        cookie: &str,
        view_as: Option<Uuid>,
        body: Option<Value>,
    ) -> Response<Body> {
        match view_as {
            Some(player) => {
                self.call_viewing_as(method, &uri, Some(cookie), &player.to_string(), body)
                    .await
            }
            None => self.call(method, &uri, Some(cookie), body).await,
        }
    }

    /// Creates a conversation and returns its id.
    pub async fn new_conversation(&self, who: &Actor, view_as: Option<Uuid>) -> Uuid {
        let response = self
            .chat_call(
                Method::POST,
                "/api/v1/chat/conversations".to_owned(),
                &who.cookie,
                view_as,
                None,
            )
            .await;
        assert_eq!(response.status(), StatusCode::CREATED);
        body_json(response).await["id"].as_str().unwrap().parse().unwrap()
    }

    /// Sends a message and returns the response before its body is read.
    pub async fn send_chat(
        &self,
        who: &Actor,
        view_as: Option<Uuid>,
        conversation: Uuid,
        text: &str,
    ) -> Response<Body> {
        self.chat_call(
            Method::POST,
            format!("/api/v1/chat/conversations/{conversation}/messages"),
            &who.cookie,
            view_as,
            Some(json!({"message": text})),
        )
        .await
    }

    /// Sends a message, expects a stream, and reads it to the end.
    pub async fn say(
        &self,
        who: &Actor,
        view_as: Option<Uuid>,
        conversation: Uuid,
        text: &str,
    ) -> Vec<SseEvent> {
        let response = self.send_chat(who, view_as, conversation, text).await;
        assert_eq!(response.status(), StatusCode::OK, "sending {text:?}");
        collect(response).await
    }

    pub async fn chat_get(&self, who: &Actor, view_as: Option<Uuid>, conversation: Uuid) -> Response<Body> {
        self.chat_call(
            Method::GET,
            format!("/api/v1/chat/conversations/{conversation}"),
            &who.cookie,
            view_as,
            None,
        )
        .await
    }

    pub async fn chat_list(&self, who: &Actor, view_as: Option<Uuid>) -> Response<Body> {
        self.chat_call(
            Method::GET,
            "/api/v1/chat/conversations".to_owned(),
            &who.cookie,
            view_as,
            None,
        )
        .await
    }

    pub async fn chat_delete(
        &self,
        who: &Actor,
        view_as: Option<Uuid>,
        conversation: Uuid,
    ) -> Response<Body> {
        self.chat_call(
            Method::DELETE,
            format!("/api/v1/chat/conversations/{conversation}"),
            &who.cookie,
            view_as,
            None,
        )
        .await
    }

    pub async fn chat_stop(&self, who: &Actor, view_as: Option<Uuid>, conversation: Uuid) -> Response<Body> {
        self.chat_call(
            Method::POST,
            format!("/api/v1/chat/conversations/{conversation}/stop"),
            &who.cookie,
            view_as,
            None,
        )
        .await
    }

    /// Clicks Confirm or Decline (`verb`) on a card.
    pub async fn chat_action(
        &self,
        who: &Actor,
        view_as: Option<Uuid>,
        conversation: Uuid,
        action: Uuid,
        verb: &str,
    ) -> Response<Body> {
        self.chat_call(
            Method::POST,
            format!("/api/v1/chat/conversations/{conversation}/actions/{action}/{verb}"),
            &who.cookie,
            view_as,
            None,
        )
        .await
    }

    pub async fn chat_confirm(
        &self,
        who: &Actor,
        view_as: Option<Uuid>,
        conversation: Uuid,
        action: Uuid,
    ) -> Response<Body> {
        self.chat_action(who, view_as, conversation, action, "confirm")
            .await
    }

    pub async fn chat_decline(
        &self,
        who: &Actor,
        view_as: Option<Uuid>,
        conversation: Uuid,
        action: Uuid,
    ) -> Response<Body> {
        self.chat_action(who, view_as, conversation, action, "decline")
            .await
    }

    /// The messages of a conversation as the API shows them.
    pub async fn transcript(&self, who: &Actor, view_as: Option<Uuid>, conversation: Uuid) -> Value {
        let response = self.chat_get(who, view_as, conversation).await;
        assert_eq!(response.status(), StatusCode::OK);
        body_json(response).await
    }
}

/// A world with a scripted model installed.
pub struct ChatWorld {
    pub world: World,
    pub model: Arc<ScriptedModel>,
}

impl ChatWorld {
    pub async fn with(model: ScriptedModel) -> Self {
        let world = World::new().await;
        let model = Arc::new(model);
        world.app.state.chat.use_provider(model.clone());
        Self { world, model }
    }
}

/// The ids of the cards a stream announced, in order.
pub fn card_ids(events: &[SseEvent]) -> Vec<Uuid> {
    events
        .iter()
        .filter(|event| event.is("confirm"))
        .map(|event| event.data["id"].as_str().unwrap().parse().unwrap())
        .collect()
}

/// What players can read, and what a write would change, straight from the database (the chat's
/// own rows left out): pages, universes, revisions, relations, maps and their parts.
pub async fn wiki_state(app: &TestApp) -> Vec<String> {
    let mut rows = Vec::new();
    for query in [
        "SELECT hex(id) || '|' || title || '|' || coalesce(summary, '') || '|' || body || '|' || version || '|' || audience_kind || coalesce(audience_players, '') || '|' || coalesce(deleted_at, '') FROM pages ORDER BY id",
        "SELECT hex(id) || '|' || name || '|' || audience_kind || coalesce(audience_players, '') FROM universes ORDER BY id",
        "SELECT hex(id) || '|' || coalesce(hex(via_token_id), '') FROM page_revisions ORDER BY id",
        "SELECT hex(id) || '|' || version || '|' || audience_kind || coalesce(audience_players, '') FROM relations ORDER BY id",
        "SELECT hex(id) || '|' || title || '|' || audience_kind || coalesce(audience_players, '') FROM maps ORDER BY id",
        "SELECT hex(id) || '|' || x || '|' || y || '|' || label || '|' || audience_kind || coalesce(audience_players, '') FROM pins ORDER BY id",
        "SELECT hex(id) || '|' || label || '|' || audience_kind || coalesce(audience_players, '') FROM map_areas ORDER BY id",
        "SELECT hex(page_id) || '|' || hex(tag_id) FROM page_tags ORDER BY page_id, tag_id",
    ] {
        let found: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_all(&app.db.reader)
            .await
            .unwrap();
        rows.extend(found);
    }
    rows
}

/// A conversation's stored rows: `(role, state, tool, label)`, oldest first.
pub async fn stored_rows(
    app: &TestApp,
    conversation: Uuid,
) -> Vec<(String, Option<String>, Option<String>, Option<String>)> {
    sqlx::query_as("SELECT role, state, tool, label FROM messages WHERE conversation_id = ? ORDER BY seq")
        .bind(conversation)
        .fetch_all(&app.db.reader)
        .await
        .unwrap()
}

#[cfg(feature = "rag")]
impl ChatWorld {
    /// The same, with Sourcebooks configured against a fake service (ADR-154).
    pub async fn with_rag(model: ScriptedModel) -> (Self, Arc<super::rag_fake::Fake>) {
        let (fake, env) = super::rag_fake::fake_env().await;
        let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let world = World::with_env(&pairs).await;
        let model = Arc::new(model);
        world.app.state.chat.use_provider(model.clone());
        fake.clear();
        (Self { world, model }, fake)
    }
}
