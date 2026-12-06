//! The Ollama provider: `POST {OLLAMA_URL}api/chat` with `stream: true`, answered as NDJSON.
//!
//! Tool calling with streaming needs Ollama 0.8.0 or later (ADR-149). The request always carries
//! the model name, a context size and `keep_alive`, so a model shared with the Sourcebooks module
//! (same name and `num_ctx`) stays loaded. Tools are JSON-schema functions; a tool's result goes
//! back as a `tool` message.
//!
//! The client is the same hardened one the other outbound calls use: no proxy, no redirects, no
//! retries, a 3 s connect timeout. Body timeouts are applied here, on the stream: a generous
//! limit for the first byte (a cold model load is slow) and a shorter one between chunks. Lines
//! and the whole answer are size-capped. The model's `thinking` field is never forwarded.

use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::StreamExt;
use reqwest::header::CONTENT_TYPE;
use reqwest::{Response, StatusCode};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use url::Url;

use super::provider::{
    ChatProvider, ModelError, ModelEvent, ModelMessage, ModelRequest, ModelStream, ModelToolCall, ModelUsage,
    Rejection,
};
use crate::config::AssistantSettings;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the model stays loaded after a call.
const KEEP_ALIVE: &str = "30m";
const TEMPERATURE: f64 = 0.2;
/// The longest NDJSON line accepted.
pub const MAX_LINE: usize = 256 * 1024;
/// The most one round's answer may carry.
pub const MAX_RESPONSE: usize = 4 * 1024 * 1024;
/// The most of an error body read (for its first words, which are only logged).
const MAX_ERROR_BODY: usize = 4 * 1024;

/// How long the model server may be silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// Until the answer's headers arrive: includes loading the model and reading the prompt.
    pub first_byte: Duration,
    /// Between two chunks of the answer.
    pub idle: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            first_byte: Duration::from_secs(120),
            idle: Duration::from_secs(60),
        }
    }
}

pub struct OllamaProvider {
    http: reqwest::Client,
    endpoint: Url,
    model: String,
    num_ctx: u32,
    timeouts: Timeouts,
}

impl fmt::Debug for OllamaProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OllamaProvider").finish_non_exhaustive()
    }
}

impl OllamaProvider {
    pub fn new(settings: &AssistantSettings) -> Self {
        let http = crate::net::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .referer(false)
            .connect_timeout(CONNECT_TIMEOUT)
            .pool_idle_timeout(Duration::from_secs(30))
            .user_agent(format!("loreforge-chat/{}", crate::version::current()))
            .build()
            .expect("the chat's client always builds");
        let endpoint = settings
            .url
            .join("api/chat")
            .expect("a service URL with a trailing slash accepts a relative path");
        Self {
            http,
            endpoint,
            model: settings.model.clone(),
            num_ctx: settings.num_ctx,
            timeouts: Timeouts::default(),
        }
    }

    /// Other time limits (tests).
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    fn request_body(&self, request: &ModelRequest) -> Value {
        let mut messages = vec![json!({"role": "system", "content": request.system})];
        for message in &request.messages {
            messages.push(match message {
                ModelMessage::User(text) => json!({"role": "user", "content": text}),
                ModelMessage::Assistant { text, tool_calls } => {
                    let mut value = json!({"role": "assistant", "content": text});
                    if !tool_calls.is_empty() {
                        value["tool_calls"] = tool_calls
                            .iter()
                            .map(|call| json!({"function": {"name": call.name, "arguments": if call.arguments.is_object() { call.arguments.clone() } else { json!({}) }}}))
                            .collect();
                    }
                    value
                }
                ModelMessage::Tool { name, content, .. } => {
                    json!({"role": "tool", "content": content, "tool_name": name})
                }
            });
        }
        let mut body = json!({
            "model": self.model,
            "stream": true,
            "keep_alive": KEEP_ALIVE,
            "options": {"num_ctx": self.num_ctx, "num_predict": self.num_ctx / 4, "temperature": TEMPERATURE},
            "messages": messages,
        });
        if !request.tools.is_empty() {
            body["tools"] = request
                .tools
                .iter()
                .map(|tool| {
                    json!({"type": "function", "function": {
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters,
                    }})
                })
                .collect();
        }
        body
    }

    /// Why an HTTP error answer was one. The body's first words are logged, never returned.
    async fn rejection(&self, mut response: Response) -> Rejection {
        let status = response.status();
        let mut body = Vec::new();
        while body.len() < MAX_ERROR_BODY {
            match tokio::time::timeout(self.timeouts.idle, response.chunk()).await {
                Ok(Ok(Some(chunk))) => body.extend_from_slice(&chunk),
                _ => break,
            }
        }
        body.truncate(MAX_ERROR_BODY);
        let text = String::from_utf8_lossy(&body);
        // Status and size only: the body may quote the model's output (ADR-149).
        tracing::warn!(%status, length = text.trim().len(), "the language model refused the chat request");
        if status == StatusCode::NOT_FOUND {
            Rejection::ModelMissing
        } else if status == StatusCode::BAD_REQUEST && text.contains("does not support tools") {
            Rejection::NoToolSupport
        } else {
            Rejection::Other
        }
    }
}

impl ChatProvider for OllamaProvider {
    fn stream(&self, request: ModelRequest) -> BoxFuture<'_, Result<ModelStream, ModelError>> {
        Box::pin(async move {
            let body = serde_json::to_vec(&self.request_body(&request)).map_err(|_| ModelError::Protocol)?;
            let send = self
                .http
                .post(self.endpoint.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(body)
                .send();
            let response = match tokio::time::timeout(self.timeouts.first_byte, send).await {
                Err(_) => {
                    tracing::warn!("the language model did not start answering in time");
                    return Err(ModelError::Timeout);
                }
                Ok(Err(err)) => {
                    let err = err.without_url();
                    tracing::warn!(error = %err, "the language model could not be reached");
                    return Err(if err.is_timeout() {
                        ModelError::Timeout
                    } else {
                        ModelError::Unreachable
                    });
                }
                Ok(Ok(response)) => response,
            };
            if !response.status().is_success() {
                return Err(ModelError::Rejected(self.rejection(response).await));
            }
            Ok(answer_stream(response, self.timeouts.idle))
        })
    }

    fn kind(&self) -> &'static str {
        "ollama"
    }
}

// ---- reading the answer -------------------------------------------------------------------------

struct Reader {
    response: Response,
    idle: Duration,
    buf: Vec<u8>,
    total: usize,
    queue: VecDeque<ModelEvent>,
    finished: bool,
}

fn answer_stream(response: Response, idle: Duration) -> ModelStream {
    let reader = Reader {
        response,
        idle,
        buf: Vec::new(),
        total: 0,
        queue: VecDeque::new(),
        finished: false,
    };
    futures_util::stream::unfold(reader, |mut reader| async move {
        let item = reader.next_event().await?;
        if item.is_err() {
            reader.finished = true;
        }
        Some((item, reader))
    })
    .boxed()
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
            if let Some(end) = self.buf.iter().position(|&byte| byte == b'\n') {
                if end > MAX_LINE {
                    return Some(Err(self.fail(ModelError::Protocol, "an oversize line")));
                }
                let line: Vec<u8> = self.buf.drain(..=end).collect();
                match parse_line(&line[..end], &mut self.queue) {
                    Ok(true) => {
                        self.finished = true;
                        self.buf.clear();
                    }
                    Ok(false) => {}
                    Err(err) => return Some(Err(self.fail(err, "a line that did not parse"))),
                }
                continue;
            }
            if self.buf.len() > MAX_LINE {
                return Some(Err(self.fail(ModelError::Protocol, "an oversize line")));
            }
            match tokio::time::timeout(self.idle, self.response.chunk()).await {
                Err(_) => return Some(Err(self.fail(ModelError::Timeout, "a pause that was too long"))),
                Ok(Err(err)) => {
                    let err = err.without_url();
                    let kind = if err.is_timeout() {
                        ModelError::Timeout
                    } else {
                        ModelError::Truncated
                    };
                    tracing::warn!(error = %err, "the language model's answer broke off");
                    return Some(Err(self.fail(kind, "a broken connection")));
                }
                Ok(Ok(Some(chunk))) => {
                    self.total += chunk.len();
                    if self.total > MAX_RESPONSE {
                        return Some(Err(self.fail(ModelError::Protocol, "an oversize answer")));
                    }
                    self.buf.extend_from_slice(&chunk);
                }
                Ok(Ok(None)) => {
                    // The end of the body: a last line may lack its newline.
                    let rest = std::mem::take(&mut self.buf);
                    match parse_line(&rest, &mut self.queue) {
                        Ok(true) => self.finished = true,
                        Ok(false) => {
                            return Some(Err(self.fail(ModelError::Truncated, "an answer without its end")));
                        }
                        Err(err) => return Some(Err(self.fail(err, "a line that did not parse"))),
                    }
                }
            }
        }
    }

    fn fail(&mut self, err: ModelError, what: &str) -> ModelError {
        tracing::warn!(error = %err, "the language model sent {what}");
        self.finished = true;
        self.buf.clear();
        err
    }
}

#[derive(Deserialize)]
struct Line {
    error: Option<Value>,
    message: Option<LineMessage>,
    #[serde(default)]
    done: bool,
    done_reason: Option<String>,
    prompt_eval_count: Option<u32>,
    eval_count: Option<u32>,
}

#[derive(Deserialize)]
struct LineMessage {
    content: Option<String>,
    tool_calls: Option<Vec<LineCall>>,
}

#[derive(Deserialize)]
struct LineCall {
    id: Option<String>,
    function: LineFunction,
}

#[derive(Deserialize)]
struct LineFunction {
    name: String,
    arguments: Option<Value>,
}

/// Parses one NDJSON line into events; whether it was the final one. Blank lines are skipped.
fn parse_line(line: &[u8], queue: &mut VecDeque<ModelEvent>) -> Result<bool, ModelError> {
    let line = line.trim_ascii();
    if line.is_empty() {
        return Ok(false);
    }
    let parsed: Line = serde_json::from_slice(line).map_err(|_| ModelError::Protocol)?;
    if let Some(error) = parsed.error
        && !error.is_null()
    {
        // Never the text: the server quotes what the model wrote, which is built from wiki content.
        tracing::warn!(
            length = error.to_string().len(),
            "the language model reported an error"
        );
        return Err(ModelError::Upstream);
    }
    if let Some(message) = parsed.message {
        // `thinking` and every other field are deliberately not read.
        if let Some(content) = message.content
            && !content.is_empty()
        {
            queue.push_back(ModelEvent::Text(content));
        }
        for call in message.tool_calls.into_iter().flatten() {
            queue.push_back(ModelEvent::ToolCall(ModelToolCall {
                id: call.id.filter(|id| !id.is_empty()),
                arguments: arguments_value(call.function.arguments),
                name: call.function.name,
            }));
        }
    }
    if parsed.done && parsed.done_reason.as_deref() == Some("length") {
        // The answer hit the token limit: it is cut off, not complete.
        tracing::warn!("the language model stopped at its length limit");
        return Err(ModelError::Truncated);
    }
    if parsed.done {
        let usage = match (parsed.prompt_eval_count, parsed.eval_count) {
            (Some(prompt_tokens), Some(completion_tokens)) => Some(ModelUsage {
                prompt_tokens,
                completion_tokens,
            }),
            _ => None,
        };
        queue.push_back(ModelEvent::Done { usage });
    }
    Ok(parsed.done)
}

/// A call's arguments: absent or null means no arguments, a string holding an object is parsed
/// once, and anything else is passed on as it came. The turn answers such a call with a tool error
/// the model can read, instead of failing the whole answer.
fn arguments_value(arguments: Option<Value>) -> Value {
    match arguments {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(&text) {
            Ok(value @ Value::Object(_)) => value,
            _ => Value::String(text),
        },
        Some(value) => value,
    }
}
