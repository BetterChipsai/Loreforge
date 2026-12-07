//! What the chat needs from a language model, and nothing about which one it is (ADR-149).
//!
//! A provider turns one request (system prompt, conversation, offered tools) into a stream of
//! text deltas, complete tool calls and a final `Done`. Nothing here is specific to Ollama: the
//! model name, sampling and context size are held by the provider instance, tool calls carry an
//! optional id for APIs that correlate results by id, and [`ModelUsage`] is there for metering.
//! A cloud provider adds its own implementation and error mapping, and nothing else changes.
//!
//! Errors carry no URL, model name or upstream text: the provider logs the detail, the person sees
//! a generic message.

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use serde_json::Value;

/// One round of a turn: what the model is sent.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelRequest {
    /// The fixed system prompt (`loreforge_domain::chat::SYSTEM_PROMPT`).
    pub system: String,
    pub messages: Vec<ModelMessage>,
    /// Empty means "answer without tools".
    pub tools: Vec<ModelTool>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ModelMessage {
    User(String),
    Assistant {
        text: String,
        tool_calls: Vec<ModelToolCall>,
    },
    /// A tool's result, produced this turn for the effective viewer.
    Tool {
        call_id: Option<String>,
        name: String,
        content: String,
    },
}

/// A tool as offered to the model: a name, what it does and a JSON Schema of its arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelTool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// A tool call the model made. `arguments` is whatever the model produced; the tool layer
/// validates it.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelToolCall {
    pub id: Option<String>,
    pub name: String,
    pub arguments: Value,
}

/// What a round's stream yields, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum ModelEvent {
    /// A piece of the answer; never empty.
    Text(String),
    /// A complete tool call. A round may make several.
    ToolCall(ModelToolCall),
    /// The round is over. Exactly once, last.
    Done { usage: Option<ModelUsage> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
}

/// Why a round failed. The display texts are fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    /// Connection refused, DNS, TLS: nothing answered.
    #[error("the language model could not be reached")]
    Unreachable,
    /// No first byte, or too long a pause between chunks.
    #[error("the language model did not answer in time")]
    Timeout,
    /// An HTTP error before any streaming.
    #[error("the language model refused the request")]
    Rejected(Rejection),
    /// Bad JSON, an oversize line or an unexpected shape.
    #[error("the language model sent something unexpected")]
    Protocol,
    /// The stream ended without a final `Done`.
    #[error("the language model's answer was cut off")]
    Truncated,
    /// The model server reported an error in the middle of the stream.
    #[error("the language model reported an error")]
    Upstream,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    /// The configured model is not there (not pulled).
    ModelMissing,
    /// The model, or the server's version, cannot do tool calling.
    NoToolSupport,
    /// The cloud refused the key (401, 403).
    Credentials,
    /// The cloud's rate limit (429).
    RateLimited,
    /// The cloud model declined to answer.
    Refused,
    /// The day's token ceiling is used up (ADR-155).
    Budget,
    Other,
}

pub type ModelStream = BoxStream<'static, Result<ModelEvent, ModelError>>;

/// A language model the chat can use. Hand-rolled futures instead of `async fn` so the trait is
/// object safe without another dependency.
pub trait ChatProvider: Send + Sync + std::fmt::Debug + 'static {
    /// Starts one round. The stream ends after `Done` or after an error item; dropping it cancels
    /// the call.
    fn stream(&self, request: ModelRequest) -> BoxFuture<'_, Result<ModelStream, ModelError>>;

    /// Which provider this is, for logs only.
    fn kind(&self) -> &'static str;
}
