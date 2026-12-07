//! The Claude API as a chat provider (ADR-155): `POST /v1/messages` with `stream: true`, read as
//! server-sent events.
//!
//! What it sends and why:
//! - The endpoint is a constant. A configurable URL would receive the key; tests and `dev-tools`
//!   builds use [`ClaudeProvider::serving`] instead.
//! - The key goes in `x-api-key` only, marked sensitive. It is never logged, never in an error and
//!   never in a body. The client follows no redirects (a redirect target would not get the key
//!   anyway) and retries nothing.
//! - Never sent: `temperature`, `top_p`, `top_k` (a 400 on this API version), `thinking`,
//!   `budget_tokens`, `tool_choice`, an assistant prefill and a top-level `cache_control`. Options
//!   known only for Opus 5 (`output_config`, the fallback beta) go to `claude-opus-5*` ids and no
//!   other.
//! - The system prompt and the tools carry the cache marks: they are the same for every account
//!   and hold no campaign data. Tools are sorted by name, so the prefix is byte-stable.
//!
//! Thinking: Opus 5.5 returns thinking blocks with signatures, and the next request of the same
//! tool loop must carry that assistant message exactly as it came. The provider keeps each such
//! message in a table keyed by its tool call ids and puts it back; the chat's types are
//! unchanged. Across turns the chat stores only text, which is valid. A tool call whose message is
//! gone from the table fails the turn rather than send a broken history.
//!
//! Errors carry no upstream text: the reason a DM can act on goes to [`CloudSpend`], players only
//! ever see the chat's generic failure.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use futures_util::stream::StreamExt;
use loreforge_domain::assistant::AssistantCloudState;
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use reqwest::{Response, StatusCode};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

use super::sse::{self, Frame};
use super::{
    API_VERSION, CLOUD_MAX_OUTPUT, CloudError, CloudFile, CloudKey, CloudSpend, EFFORT, ENDPOINT,
    FALLBACK_BETA, takes_opus_options,
};
use crate::chat::ollama::{MAX_RESPONSE, request_chars};
use crate::chat::provider::{
    ChatProvider, ModelError, ModelEvent, ModelMessage, ModelRequest, ModelStream, ModelToolCall, ModelUsage,
    Rejection,
};
use crate::chat::{CLOUD_NUM_CTX, prompt_chars};
use crate::clock::now_ms;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// The most of an error body read (only looked at, never kept or shown).
const MAX_ERROR_BODY: usize = 4 * 1024;
/// The most of a model lookup's answer read.
const MAX_CHECK_BODY: usize = 64 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a kept assistant message waits for its tool results: far more than a turn takes.
const REPLAY_TTL: Duration = Duration::from_secs(30 * 60);
/// The most assistant messages kept.
const REPLAY_CAP: usize = 256;
/// The most content blocks one answer may open.
const MAX_BLOCKS: usize = 1024;

/// How long the API may be silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// Until the answer's headers arrive.
    pub first_byte: Duration,
    /// Between two chunks of the answer (pings count).
    pub idle: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            first_byte: Duration::from_secs(60),
            idle: Duration::from_secs(60),
        }
    }
}

/// What a check of the stored key found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckResult {
    pub ok: bool,
    pub state: AssistantCloudState,
    pub max_input_tokens: Option<u32>,
}

/// An assistant message as the API sent it, kept for the next round of its tool loop.
struct Replay {
    content: Arc<Vec<Value>>,
    tools: Arc<Vec<Value>>,
    at: Instant,
}

/// A kept message's blocks and the tools of its loop.
type Kept = (Arc<Vec<Value>>, Arc<Vec<Value>>);

#[derive(Default)]
struct Replays(Mutex<HashMap<String, Replay>>);

impl Replays {
    fn get(&self, id: &str) -> Option<Kept> {
        let table = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = table.get(id).filter(|entry| entry.at.elapsed() < REPLAY_TTL)?;
        Some((Arc::clone(&entry.content), Arc::clone(&entry.tools)))
    }

    fn put(&self, ids: &[String], content: Vec<Value>, tools: Arc<Vec<Value>>) {
        let content = Arc::new(content);
        let mut table = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        table.retain(|_, entry| entry.at.elapsed() < REPLAY_TTL);
        while table.len() + ids.len() > REPLAY_CAP {
            let Some(oldest) = table
                .iter()
                .min_by_key(|(_, entry)| entry.at)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            table.remove(&oldest);
        }
        let now = Instant::now();
        for id in ids {
            table.insert(
                id.clone(),
                Replay {
                    content: Arc::clone(&content),
                    tools: Arc::clone(&tools),
                    at: now,
                },
            );
        }
    }
}

/// The tokens a request set aside; settled with what it used, or with the estimate when it never
/// said (the guard drops when the answer ends or the turn lets go of the stream).
struct SpendGuard {
    spend: Arc<CloudSpend>,
    reservation: Option<crate::chat::spend::Reservation>,
    estimate: u64,
    used: Option<u64>,
}

impl SpendGuard {
    fn settle_with(&mut self, used: u64) {
        self.used = Some(used);
        if let Some(reservation) = self.reservation.take() {
            self.spend.settle(reservation, used);
        }
    }
}

impl Drop for SpendGuard {
    fn drop(&mut self) {
        if let Some(reservation) = self.reservation.take() {
            self.spend.settle(reservation, self.used.unwrap_or(self.estimate));
        }
    }
}

/// The Claude API as a chat provider.
pub struct ClaudeProvider {
    http: reqwest::Client,
    /// `…/v1/messages`.
    messages_url: Url,
    /// The API's origin; model lookups are `v1/models/{id}` under it.
    base: Url,
    key: CloudKey,
    model: String,
    daily_ceiling: u32,
    timeouts: Timeouts,
    live: Arc<AtomicBool>,
    revoked: CancellationToken,
    spend: Arc<CloudSpend>,
    replay: Arc<Replays>,
    /// Whether the client honours `HTTPS_PROXY` (production: yes).
    proxy: bool,
}

impl ClaudeProvider {
    /// A provider for the real API.
    pub fn new(file: &CloudFile) -> Self {
        let base = Url::parse(ENDPOINT).expect("the endpoint is a URL");
        Self::build(file, base, false)
    }

    /// A provider that talks to `base` instead of the API (tests and `dev-tools` builds only; no
    /// proxy, and plain http is allowed).
    pub fn serving(file: &CloudFile, base: Url) -> Self {
        Self::build(file, base, true)
    }

    fn build(file: &CloudFile, base: Url, local: bool) -> Self {
        let mut http = crate::net::client_builder()
            .https_only(!local)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .connect_timeout(CONNECT_TIMEOUT)
            .pool_idle_timeout(Duration::from_secs(30))
            .user_agent(format!("loreforge-chat/{}", crate::version::current()));
        if local {
            http = http.no_proxy();
        }
        Self {
            http: http.build().expect("the cloud client always builds"),
            messages_url: base
                .join("v1/messages")
                .expect("a base URL accepts a relative path"),
            base,
            key: file.key.clone(),
            model: file.model.clone(),
            daily_ceiling: file.daily_token_ceiling,
            timeouts: Timeouts::default(),
            live: Arc::new(AtomicBool::new(true)),
            revoked: CancellationToken::new(),
            spend: Arc::default(),
            replay: Arc::default(),
            proxy: !local,
        }
    }

    /// Hands the provider the chat's shared spend counters.
    #[must_use]
    pub fn with_spend(mut self, spend: Arc<CloudSpend>) -> Self {
        self.spend = spend;
        self
    }

    /// Other time limits (tests).
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Ends every call at once: the key was removed or replaced, or the cloud was switched off.
    pub fn revoke(&self) {
        self.live.store(false, Ordering::SeqCst);
        self.revoked.cancel();
    }

    pub fn is_live(&self) -> bool {
        self.live.load(Ordering::SeqCst)
    }

    /// The flag [`ClaudeProvider::revoke`] clears, for a writer that must revoke before it commits.
    pub fn live_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.live)
    }

    /// The model id this provider asks for.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Whether outbound calls honour the proxy environment (they do against the real API).
    pub fn honours_proxy(&self) -> bool {
        self.proxy
    }

    /// Where requests go.
    pub fn messages_url(&self) -> &Url {
        &self.messages_url
    }

    /// Why the last call failed, if the reason is one a DM can act on.
    pub fn last_error(&self) -> Option<CloudError> {
        self.spend.last_error()
    }

    fn headers(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut key =
            HeaderValue::from_str(self.key.expose()).unwrap_or_else(|_| HeaderValue::from_static(""));
        key.set_sensitive(true);
        let request = request
            .header("x-api-key", key)
            .header("anthropic-version", API_VERSION);
        if takes_opus_options(&self.model) {
            request.header("anthropic-beta", FALLBACK_BETA)
        } else {
            request
        }
    }

    /// Asks the API whether the key and model are good, spending no tokens.
    pub async fn check(&self) -> CheckResult {
        let failed = |state| CheckResult {
            ok: false,
            state,
            max_input_tokens: None,
        };
        let Ok(url) = self.base.join(&format!("v1/models/{}", self.model)) else {
            return failed(AssistantCloudState::Off);
        };
        let send = self.headers(self.http.get(url)).send();
        let response = tokio::select! {
            () = self.revoked.cancelled() => return failed(AssistantCloudState::Off),
            result = tokio::time::timeout(CHECK_TIMEOUT, send) => match result {
                Ok(Ok(response)) => response,
                Ok(Err(err)) => {
                    tracing::warn!(error = %err.without_url(), "the cloud model could not be reached");
                    return failed(AssistantCloudState::Off);
                }
                Err(_) => {
                    tracing::warn!("the cloud model did not answer in time");
                    return failed(AssistantCloudState::Off);
                }
            },
        };
        let status = response.status();
        if !status.is_success() {
            tracing::warn!(%status, "the cloud model lookup was refused");
            return match self.note_status(status) {
                Some(CloudError::KeyRejected) => failed(AssistantCloudState::KeyRejected),
                Some(CloudError::ModelNotFound) => failed(AssistantCloudState::ModelNotFound),
                Some(CloudError::RateLimited) => failed(AssistantCloudState::RateLimited),
                _ => failed(AssistantCloudState::Off),
            };
        }
        let body = read_capped(response, MAX_CHECK_BODY, CHECK_TIMEOUT).await;
        let max_input_tokens = body
            .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
            .and_then(|value| value.get("max_input_tokens")?.as_u64())
            .map(|tokens| u32::try_from(tokens).unwrap_or(u32::MAX));
        self.spend.clear_error();
        CheckResult {
            ok: true,
            state: AssistantCloudState::On,
            max_input_tokens,
        }
    }

    /// Remembers why a status was refused, in the terms the card shows.
    fn note_status(&self, status: StatusCode) -> Option<CloudError> {
        let error = match status.as_u16() {
            401 | 403 => CloudError::KeyRejected,
            404 => CloudError::ModelNotFound,
            429 => CloudError::RateLimited,
            _ => return None,
        };
        self.spend.set_error(error);
        Some(error)
    }

    fn reject(&self, status: StatusCode) -> ModelError {
        match status.as_u16() {
            401 | 403 => {
                self.spend.set_error(CloudError::KeyRejected);
                ModelError::Rejected(Rejection::Credentials)
            }
            404 => {
                self.spend.set_error(CloudError::ModelNotFound);
                ModelError::Rejected(Rejection::ModelMissing)
            }
            429 => {
                self.spend.set_error(CloudError::RateLimited);
                ModelError::Rejected(Rejection::RateLimited)
            }
            500..=599 => ModelError::Upstream,
            _ => ModelError::Rejected(Rejection::Other),
        }
    }

    /// Builds the request body. `strip_thinking` leaves the thinking blocks out of kept messages
    /// (the one retry after a signature complaint). Also says whether the body holds any.
    fn body(&self, request: &ModelRequest, strip_thinking: bool) -> Result<Built, ModelError> {
        let mut turns: Vec<(&'static str, Vec<Value>)> = Vec::new();
        let mut kept_tools: Option<Arc<Vec<Value>>> = None;
        let mut had_thinking = false;
        let mut push = |role: &'static str, blocks: Vec<Value>| match turns.last_mut() {
            Some((last, content)) if *last == role => content.extend(blocks),
            _ => turns.push((role, blocks)),
        };
        for message in &request.messages {
            match message {
                ModelMessage::User(text) => {
                    if !text.trim().is_empty() {
                        push("user", vec![json!({"type": "text", "text": text})]);
                    }
                }
                ModelMessage::Assistant { text, tool_calls } if tool_calls.is_empty() => {
                    if !text.trim().is_empty() {
                        push("assistant", vec![json!({"type": "text", "text": text})]);
                    }
                }
                ModelMessage::Assistant { tool_calls, .. } => {
                    let id = tool_calls[0].id.as_deref().ok_or(ModelError::Protocol)?;
                    let Some((content, tools)) = self.replay.get(id) else {
                        tracing::warn!("a tool round's assistant message is no longer kept");
                        return Err(ModelError::Protocol);
                    };
                    kept_tools.get_or_insert(tools);
                    let blocks = content
                        .iter()
                        .filter(|block| {
                            let thinking = matches!(
                                block.get("type").and_then(Value::as_str),
                                Some("thinking" | "redacted_thinking")
                            );
                            had_thinking |= thinking;
                            !(thinking && strip_thinking)
                        })
                        .cloned()
                        .collect();
                    push("assistant", blocks);
                }
                ModelMessage::Tool { call_id, content, .. } => {
                    let id = call_id.as_deref().ok_or(ModelError::Protocol)?;
                    push(
                        "user",
                        vec![json!({"type": "tool_result", "tool_use_id": id, "content": content})],
                    );
                }
            }
        }
        // The first message must be the person's.
        while turns.first().is_some_and(|(role, _)| *role == "assistant") {
            turns.remove(0);
        }
        if turns.is_empty() || turns.iter().any(|(_, blocks)| blocks.is_empty()) {
            return Err(ModelError::Protocol);
        }
        let messages: Vec<Value> = turns
            .into_iter()
            .map(|(role, content)| json!({"role": role, "content": content}))
            .collect();

        // Tools: sorted by name, the last one marked for the cache. After the tool limit the turn
        // sends none, and the ones this loop started with are sent again, byte for byte.
        let tools: Arc<Vec<Value>> = if request.tools.is_empty() {
            kept_tools.unwrap_or_default()
        } else {
            let mut sorted: Vec<_> = request.tools.iter().collect();
            sorted.sort_by(|a, b| a.name.cmp(&b.name));
            let mut tools: Vec<Value> = sorted
                .into_iter()
                .map(|tool| {
                    json!({"name": tool.name, "description": tool.description, "input_schema": tool.parameters})
                })
                .collect();
            if let Some(Value::Object(last)) = tools.last_mut() {
                last.insert("cache_control".to_owned(), json!({"type": "ephemeral"}));
            }
            Arc::new(tools)
        };

        let mut body = Map::new();
        body.insert("model".to_owned(), json!(self.model));
        body.insert("max_tokens".to_owned(), json!(CLOUD_MAX_OUTPUT));
        body.insert(
            "system".to_owned(),
            json!([{"type": "text", "text": request.system, "cache_control": {"type": "ephemeral"}}]),
        );
        body.insert("messages".to_owned(), Value::Array(messages));
        if !tools.is_empty() {
            body.insert("tools".to_owned(), Value::Array(tools.as_ref().clone()));
        }
        body.insert("stream".to_owned(), Value::Bool(true));
        if takes_opus_options(&self.model) {
            body.insert("output_config".to_owned(), json!({"effort": EFFORT}));
            body.insert("fallbacks".to_owned(), json!("default"));
        }
        let bytes = serde_json::to_vec(&Value::Object(body)).map_err(|_| ModelError::Protocol)?;
        Ok(Built {
            bytes,
            had_thinking,
            tools,
        })
    }

    /// Sends the request; the headers of the answer, or why there are none.
    async fn post(&self, bytes: Vec<u8>) -> Result<Response, ModelError> {
        let send = self
            .headers(self.http.post(self.messages_url.clone()))
            .header(CONTENT_TYPE, "application/json")
            .body(bytes)
            .send();
        tokio::select! {
            biased;
            () = self.revoked.cancelled() => Err(ModelError::Unreachable),
            result = tokio::time::timeout(self.timeouts.first_byte, send) => match result {
                Err(_) => {
                    tracing::warn!("the cloud model did not start answering in time");
                    Err(ModelError::Timeout)
                }
                Ok(Err(err)) => {
                    let err = err.without_url();
                    tracing::warn!(error = %err, "the cloud model could not be reached");
                    Err(if err.is_timeout() { ModelError::Timeout } else { ModelError::Unreachable })
                }
                Ok(Ok(response)) => Ok(response),
            },
        }
    }

    async fn start(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        // A revoked provider sends nothing, whatever turn is still holding it.
        if !self.is_live() {
            return Err(ModelError::Unreachable);
        }
        // Fails closed: a request bigger than the cloud budget is never sent (ADR-155).
        let limit = prompt_chars(CLOUD_NUM_CTX as usize) + CLOUD_NUM_CTX as usize;
        if request_chars(&request) > limit {
            tracing::error!("a chat request was larger than the cloud budget allows");
            return Err(ModelError::Protocol);
        }
        let built = self.body(&request, false)?;
        // Players may use half the day's ceiling: their turns carry the read-only prompt.
        let player = request.system == loreforge_domain::chat::SYSTEM_PROMPT;
        let estimate = built.bytes.len() as u64 / 3 + u64::from(CLOUD_MAX_OUTPUT);
        let reservation = self
            .spend
            .reserve(estimate, self.daily_ceiling, player, now_ms())
            .map_err(|_| ModelError::Rejected(Rejection::Budget))?;
        let mut guard = SpendGuard {
            spend: Arc::clone(&self.spend),
            reservation: Some(reservation),
            estimate,
            used: None,
        };
        // Nothing was billed for a request that never got an answer.
        let first = match self.post(built.bytes).await {
            Ok(response) => response,
            Err(err) => {
                guard.settle_with(0);
                return Err(err);
            }
        };
        let response = if first.status().is_success() {
            first
        } else {
            let status = first.status();
            let text = read_error(first, self.timeouts.idle).await;
            tracing::warn!(%status, length = text.trim().len(), "the cloud model refused the chat request");
            if status == StatusCode::BAD_REQUEST && built.had_thinking && text.contains("signature") {
                // The kept thinking no longer fits the conversation: once more without it.
                let stripped = self.body(&request, true)?;
                let second = match self.post(stripped.bytes).await {
                    Ok(response) => response,
                    Err(err) => {
                        guard.settle_with(0);
                        return Err(err);
                    }
                };
                if !second.status().is_success() {
                    let status = second.status();
                    let _ = read_error(second, self.timeouts.idle).await;
                    guard.settle_with(0);
                    return Err(self.reject(status));
                }
                second
            } else {
                guard.settle_with(0);
                return Err(self.reject(status));
            }
        };
        let reader = Reader {
            response,
            idle: self.timeouts.idle,
            revoked: self.revoked.clone(),
            live: Arc::clone(&self.live),
            parser: sse::Parser::new(),
            total: 0,
            queue: VecDeque::new(),
            round: Round::default(),
            guard,
            replay: Arc::clone(&self.replay),
            tools: built.tools,
            spend: Arc::clone(&self.spend),
            finished: false,
        };
        Ok(futures_util::stream::unfold(reader, |mut reader| async move {
            let item = reader.next_event().await?;
            if item.is_err() {
                reader.finished = true;
            }
            Some((item, reader))
        })
        .boxed())
    }
}

struct Built {
    bytes: Vec<u8>,
    had_thinking: bool,
    tools: Arc<Vec<Value>>,
}

impl fmt::Debug for ClaudeProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClaudeProvider").finish_non_exhaustive()
    }
}

impl ChatProvider for ClaudeProvider {
    fn stream(&self, request: ModelRequest) -> BoxFuture<'_, Result<ModelStream, ModelError>> {
        Box::pin(self.start(request))
    }

    fn kind(&self) -> &'static str {
        "claude"
    }
}

/// Reads up to `cap` bytes of a body, within `patience` per chunk. `None` when it breaks off.
async fn read_capped(mut response: Response, cap: usize, patience: Duration) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        match tokio::time::timeout(patience, response.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                body.extend_from_slice(&chunk);
                if body.len() > cap {
                    return None;
                }
            }
            Ok(Ok(None)) => return Some(body),
            _ => return None,
        }
    }
}

/// An error answer's first words, only to be looked at (never logged, kept or shown).
async fn read_error(mut response: Response, patience: Duration) -> String {
    let mut body = Vec::new();
    while body.len() < MAX_ERROR_BODY {
        match tokio::time::timeout(patience, response.chunk()).await {
            Ok(Ok(Some(chunk))) => body.extend_from_slice(&chunk),
            _ => break,
        }
    }
    body.truncate(MAX_ERROR_BODY);
    String::from_utf8_lossy(&body).into_owned()
}

// ---- reading the answer -------------------------------------------------------------------------

enum Kind {
    Text,
    Thinking,
    ToolUse { id: String, name: String },
    Other,
}

struct Block {
    kind: Kind,
    /// The block as its start event sent it.
    skeleton: Value,
    text: String,
    thinking: String,
    signature: String,
    json: String,
    stopped: bool,
}

impl Block {
    /// The block as the API sent it, for the next round of the loop.
    fn raw(&self) -> Value {
        let mut value = self.skeleton.clone();
        let Some(object) = value.as_object_mut() else {
            return value;
        };
        match &self.kind {
            Kind::Text => {
                object.insert("text".to_owned(), json!(self.text));
            }
            Kind::Thinking => {
                object.insert("thinking".to_owned(), json!(self.thinking));
                if !self.signature.is_empty() || object.contains_key("signature") {
                    object.insert("signature".to_owned(), json!(self.signature));
                }
            }
            Kind::ToolUse { .. } => {
                let input = if self.json.trim().is_empty() {
                    json!({})
                } else {
                    serde_json::from_str(&self.json).unwrap_or_else(|_| json!({}))
                };
                object.insert("input".to_owned(), input);
            }
            Kind::Other => {}
        }
        value
    }
}

#[derive(Default)]
struct Round {
    blocks: BTreeMap<u64, Block>,
    input: u64,
    cache_read: u64,
    cache_creation: u64,
    output: u64,
}

impl Round {
    fn usage(&mut self, usage: Option<&Value>) {
        let Some(usage) = usage else { return };
        let read = |name: &str, into: &mut u64| {
            if let Some(tokens) = usage.get(name).and_then(Value::as_u64) {
                *into = tokens;
            }
        };
        read("input_tokens", &mut self.input);
        read("cache_read_input_tokens", &mut self.cache_read);
        read("cache_creation_input_tokens", &mut self.cache_creation);
        read("output_tokens", &mut self.output);
    }

    fn input_total(&self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_creation)
    }

    fn total(&self) -> u64 {
        self.input_total().saturating_add(self.output)
    }

    fn model_usage(&self) -> ModelUsage {
        ModelUsage {
            prompt_tokens: u32::try_from(self.input_total()).unwrap_or(u32::MAX),
            completion_tokens: u32::try_from(self.output).unwrap_or(u32::MAX),
        }
    }
}

struct Reader {
    response: Response,
    idle: Duration,
    revoked: CancellationToken,
    live: Arc<AtomicBool>,
    parser: sse::Parser,
    total: usize,
    queue: VecDeque<ModelEvent>,
    round: Round,
    guard: SpendGuard,
    replay: Arc<Replays>,
    tools: Arc<Vec<Value>>,
    spend: Arc<CloudSpend>,
    finished: bool,
}

impl Reader {
    /// The next event, or `None` at the end of the answer.
    async fn next_event(&mut self) -> Option<Result<ModelEvent, ModelError>> {
        loop {
            if let Some(event) = self.queue.pop_front() {
                return Some(Ok(event));
            }
            if self.finished {
                return None;
            }
            if !self.live.load(Ordering::SeqCst) {
                return Some(Err(self.fail(ModelError::Unreachable, "the key was revoked")));
            }
            let chunk = tokio::select! {
                biased;
                () = self.revoked.cancelled() => {
                    return Some(Err(self.fail(ModelError::Unreachable, "the key was revoked")));
                }
                chunk = tokio::time::timeout(self.idle, self.response.chunk()) => chunk,
            };
            match chunk {
                Err(_) => return Some(Err(self.fail(ModelError::Timeout, "a pause that was too long"))),
                Ok(Err(err)) => {
                    let err = err.without_url();
                    let kind = if err.is_timeout() {
                        ModelError::Timeout
                    } else {
                        ModelError::Truncated
                    };
                    tracing::warn!(error = %err, "the cloud model's answer broke off");
                    return Some(Err(self.fail(kind, "a broken connection")));
                }
                Ok(Ok(None)) => {
                    return Some(Err(
                        self.fail(ModelError::Truncated, "the stream ended without a stop")
                    ));
                }
                Ok(Ok(Some(chunk))) => {
                    self.total += chunk.len();
                    if self.total > MAX_RESPONSE {
                        return Some(Err(self.fail(ModelError::Protocol, "an oversize answer")));
                    }
                    let frames = match self.parser.push(&chunk) {
                        Ok(frames) => frames,
                        Err(sse::LineTooLong) => {
                            return Some(Err(self.fail(ModelError::Protocol, "an oversize line")));
                        }
                    };
                    for frame in frames {
                        match self.handle(&frame) {
                            Ok(true) => {
                                self.finished = true;
                                break;
                            }
                            Ok(false) => {}
                            Err(err) => return Some(Err(self.fail(err, "an event that did not fit"))),
                        }
                    }
                }
            }
        }
    }

    fn fail(&mut self, err: ModelError, why: &str) -> ModelError {
        tracing::warn!(
            provider = "claude",
            reason = why,
            "the cloud model's answer failed"
        );
        self.finished = true;
        self.queue.clear();
        // What was known of the usage counts; with none, the estimate stands.
        let known = self.round.total();
        if known > 0 {
            self.guard.settle_with(known);
        }
        err
    }

    /// Applies one event. `Ok(true)` when the answer is complete.
    fn handle(&mut self, frame: &Frame) -> Result<bool, ModelError> {
        let value: Value = serde_json::from_str(&frame.data).map_err(|_| ModelError::Protocol)?;
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .or(frame.event.as_deref())
            .unwrap_or_default();
        match kind {
            "message_start" => {
                self.round.usage(value.pointer("/message/usage"));
            }
            "content_block_start" => {
                let index = value
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or(ModelError::Protocol)?;
                let skeleton = value.get("content_block").cloned().ok_or(ModelError::Protocol)?;
                if self.round.blocks.len() >= MAX_BLOCKS {
                    return Err(ModelError::Protocol);
                }
                let mut block = Block {
                    kind: Kind::Other,
                    text: String::new(),
                    thinking: String::new(),
                    signature: String::new(),
                    json: String::new(),
                    stopped: false,
                    skeleton: skeleton.clone(),
                };
                match skeleton.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        block.kind = Kind::Text;
                        if let Some(text) = skeleton.get("text").and_then(Value::as_str)
                            && !text.is_empty()
                        {
                            block.text.push_str(text);
                            self.queue.push_back(ModelEvent::Text(text.to_owned()));
                        }
                    }
                    Some("thinking") => {
                        block.kind = Kind::Thinking;
                        block.thinking = skeleton
                            .get("thinking")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        block.signature = skeleton
                            .get("signature")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                    }
                    Some("tool_use") => {
                        let id = skeleton
                            .get("id")
                            .and_then(Value::as_str)
                            .ok_or(ModelError::Protocol)?;
                        let name = skeleton
                            .get("name")
                            .and_then(Value::as_str)
                            .ok_or(ModelError::Protocol)?;
                        block.kind = Kind::ToolUse {
                            id: id.to_owned(),
                            name: name.to_owned(),
                        };
                    }
                    _ => {}
                }
                self.round.blocks.insert(index, block);
            }
            "content_block_delta" => {
                let index = value
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or(ModelError::Protocol)?;
                let delta = value.get("delta").ok_or(ModelError::Protocol)?;
                let Some(block) = self.round.blocks.get_mut(&index) else {
                    return Ok(false);
                };
                let part = |name: &str| delta.get(name).and_then(Value::as_str);
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") if matches!(block.kind, Kind::Text) => {
                        if let Some(text) = part("text").filter(|text| !text.is_empty()) {
                            block.text.push_str(text);
                            self.queue.push_back(ModelEvent::Text(text.to_owned()));
                        }
                    }
                    Some("input_json_delta") if matches!(block.kind, Kind::ToolUse { .. }) => {
                        block.json.push_str(part("partial_json").unwrap_or_default());
                    }
                    Some("thinking_delta") if matches!(block.kind, Kind::Thinking) => {
                        block.thinking.push_str(part("thinking").unwrap_or_default());
                    }
                    Some("signature_delta") if matches!(block.kind, Kind::Thinking) => {
                        block.signature.push_str(part("signature").unwrap_or_default());
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = value
                    .get("index")
                    .and_then(Value::as_u64)
                    .ok_or(ModelError::Protocol)?;
                if let Some(block) = self.round.blocks.get_mut(&index) {
                    block.stopped = true;
                    if let Kind::ToolUse { id, name } = &block.kind {
                        // Parsed as JSON, never matched as text. A parse failure goes on as a
                        // string: the tool layer answers it with a tool error.
                        let arguments = if block.json.trim().is_empty() {
                            json!({})
                        } else {
                            serde_json::from_str(&block.json)
                                .unwrap_or_else(|_| Value::String(block.json.clone()))
                        };
                        self.queue.push_back(ModelEvent::ToolCall(ModelToolCall {
                            id: Some(id.clone()),
                            name: name.clone(),
                            arguments,
                        }));
                    }
                }
            }
            "message_delta" => {
                self.round.usage(value.get("usage"));
                let Some(stop) = value.pointer("/delta/stop_reason").and_then(Value::as_str) else {
                    return Ok(false);
                };
                return self.stop(stop);
            }
            "message_stop" => return Err(ModelError::Truncated),
            "error" => {
                let kind = value
                    .pointer("/error/type")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                // The type only: the message may quote the request.
                tracing::warn!(kind, "the cloud model reported an error mid-stream");
                return Err(ModelError::Upstream);
            }
            // `ping` and anything this version has never heard of.
            _ => {}
        }
        Ok(false)
    }

    /// The answer's last word.
    fn stop(&mut self, reason: &str) -> Result<bool, ModelError> {
        self.guard.settle_with(self.round.total());
        match reason {
            "end_turn" | "tool_use" | "stop_sequence" => {}
            "max_tokens" => return Err(ModelError::Truncated),
            "refusal" => return Err(ModelError::Rejected(Rejection::Refused)),
            _ => return Err(ModelError::Protocol),
        }
        // A tool call is only as good as its end: one that never closed is not run.
        if self
            .round
            .blocks
            .values()
            .any(|block| matches!(block.kind, Kind::ToolUse { .. }) && !block.stopped)
        {
            return Err(ModelError::Truncated);
        }
        let ids: Vec<String> = self
            .round
            .blocks
            .values()
            .filter_map(|block| match &block.kind {
                Kind::ToolUse { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect();
        if !ids.is_empty() {
            let content: Vec<Value> = self.round.blocks.values().map(Block::raw).collect();
            self.replay.put(&ids, content, Arc::clone(&self.tools));
        }
        self.spend.clear_error();
        self.queue.push_back(ModelEvent::Done {
            usage: Some(self.round.model_usage()),
        });
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::chat::provider::ModelTool;

    fn file(model: &str) -> CloudFile {
        CloudFile {
            key: CloudKey::new("sk-ant-0123456789abcdefghij"),
            hint: "ghij".to_owned(),
            model: model.to_owned(),
            include_sourcebooks: false,
            daily_token_ceiling: 2_000_000,
            acknowledged_at: 1,
        }
    }

    fn request() -> ModelRequest {
        ModelRequest {
            system: "System.".to_owned(),
            messages: vec![ModelMessage::User("Hi".to_owned())],
            tools: vec![
                ModelTool {
                    name: "zeta".to_owned(),
                    description: "z".to_owned(),
                    parameters: json!({"type": "object"}),
                },
                ModelTool {
                    name: "alpha".to_owned(),
                    description: "a".to_owned(),
                    parameters: json!({"type": "object"}),
                },
            ],
        }
    }

    #[test]
    fn the_body_has_no_forbidden_field_and_sorts_and_marks_the_tools() {
        let provider = ClaudeProvider::new(&file("claude-opus-5-5"));
        let built = provider.body(&request(), false).unwrap();
        let body: Value = serde_json::from_slice(&built.bytes).unwrap();
        for key in [
            "temperature",
            "top_p",
            "top_k",
            "thinking",
            "tool_choice",
            "cache_control",
        ] {
            assert!(body.get(key).is_none(), "{key}");
        }
        assert!(!String::from_utf8(built.bytes).unwrap().contains("budget_tokens"));
        assert_eq!(body["stream"], true);
        assert_eq!(body["model"], "claude-opus-5-5");
        assert_eq!(body["output_config"], json!({"effort": "medium"}));
        assert_eq!(body["fallbacks"], "default");
        assert_eq!(body["tools"][0]["name"], "alpha");
        assert!(body["tools"][0].get("cache_control").is_none());
        assert_eq!(body["tools"][1]["name"], "zeta");
        assert_eq!(body["tools"][1]["cache_control"], json!({"type": "ephemeral"}));
        assert_eq!(body["system"][0]["cache_control"], json!({"type": "ephemeral"}));
    }

    #[test]
    fn only_opus_5_ids_get_the_opus_options() {
        for (model, opus) in [
            ("claude-opus-5-5", true),
            ("claude-sonnet-5-5", false),
            ("claude-haiku-5-5", false),
            ("claude-opus-4-1", false),
        ] {
            let provider = ClaudeProvider::new(&file(model));
            let body: Value =
                serde_json::from_slice(&provider.body(&request(), false).unwrap().bytes).unwrap();
            assert_eq!(body.get("output_config").is_some(), opus, "{model}");
            assert_eq!(body.get("fallbacks").is_some(), opus, "{model}");
            assert_eq!(body["model"], model);
        }
    }

    #[test]
    fn messages_merge_by_role_and_never_start_with_the_assistant() {
        let provider = ClaudeProvider::new(&file("claude-sonnet-5-5"));
        let mut request = request();
        request.tools.clear();
        request.messages = vec![
            ModelMessage::Assistant {
                text: "Orphan.".to_owned(),
                tool_calls: Vec::new(),
            },
            ModelMessage::User("One".to_owned()),
            ModelMessage::User(String::new()),
            ModelMessage::User("Two".to_owned()),
            ModelMessage::Assistant {
                text: "Reply".to_owned(),
                tool_calls: Vec::new(),
            },
            ModelMessage::User("Three".to_owned()),
        ];
        let body: Value = serde_json::from_slice(&provider.body(&request, false).unwrap().bytes).unwrap();
        let roles: Vec<&str> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["user", "assistant", "user"]);
        assert_eq!(body["messages"][0]["content"].as_array().unwrap().len(), 2);
        assert!(body.get("tools").is_none());
    }

    #[test]
    fn a_tool_round_with_no_kept_message_is_a_protocol_error() {
        let provider = ClaudeProvider::new(&file("claude-opus-5-5"));
        let mut request = request();
        request.messages.push(ModelMessage::Assistant {
            text: String::new(),
            tool_calls: vec![ModelToolCall {
                id: Some("toolu_missing".to_owned()),
                name: "alpha".to_owned(),
                arguments: json!({}),
            }],
        });
        assert!(matches!(
            provider.body(&request, false),
            Err(ModelError::Protocol)
        ));
    }

    #[test]
    fn the_production_client_honours_the_proxy_and_the_test_one_does_not() {
        assert!(ClaudeProvider::new(&file("claude-opus-5-5")).honours_proxy());
        let served = ClaudeProvider::serving(
            &file("claude-opus-5-5"),
            Url::parse("http://127.0.0.1:1/").unwrap(),
        );
        assert!(!served.honours_proxy());
        assert_eq!(
            ClaudeProvider::new(&file("claude-opus-5-5"))
                .messages_url()
                .as_str(),
            "https://api.anthropic.com/v1/messages"
        );
    }

    #[tokio::test]
    async fn the_production_client_never_connects_over_plain_http() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let provider = ClaudeProvider::build(&file("claude-opus-5-5"), base, false);
        let outcome = provider.stream(request()).await;
        assert!(matches!(outcome, Err(ModelError::Unreachable)));
        let accepted = tokio::time::timeout(Duration::from_millis(200), listener.accept()).await;
        assert!(accepted.is_err(), "the key was offered to a plain http server");
    }

    #[test]
    fn nothing_prints_the_key() {
        let provider = ClaudeProvider::new(&file("claude-opus-5-5"));
        let text = format!("{provider:?}");
        assert!(!text.contains("sk-ant") && !text.contains("0123456789"));
    }
}
