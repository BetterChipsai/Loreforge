//! The tools AI agents read the wiki with (ADR-144). This layer knows nothing about MCP: the MCP
//! endpoint (`crate::mcp`) and a future built-in chat both call [`call_tool`] in-process.
//!
//! Everything a tool returns is built from data the projection layer produced for one viewer
//! (INV-1, INV-2): [`ToolOutput`] can only be constructed from a `Projected<T>` or from text a
//! domain renderer made out of one. A hidden object and a missing one give the same
//! [`ToolError::NotFound`] (INV-4).

mod map_tools;
pub mod prompts;
mod publish;
#[cfg(feature = "rag")]
mod sourcebooks;
mod tools;
mod writes;

use loreforge_domain::accounts::Role;
use loreforge_domain::agents::{AgentScopes, AgentToolSet};
use loreforge_domain::viewer::Viewer;
use loreforge_domain::visibility::Projected;
use serde::Serialize;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::http::ApiError;

pub use publish::{pin_audience_players, preview_audience};
#[cfg(feature = "rag")]
pub use sourcebooks::{
    forget_conversation, forget_conversations, module_tool_defs, offered as tools_offered_module,
};
pub use tools::{ToolDef, call_tool, call_tool_in, read_resource, tool_defs, tools_for, tools_offered};

/// The names of the Sourcebooks module's tools. Every build knows them: a base build can run over
/// data a rag build wrote, and its history must drop the turns that used them (ADR-155). The rag
/// build's tool table is checked against this list.
pub const MODULE_TOOL_NAMES: [&str; 3] = ["lookup_rules", "get_rules_entity", "ask_sourcebooks"];

/// Whether `name` is one of the module's tools (whether or not it is offered now).
pub fn is_module_tool(name: &str) -> bool {
    MODULE_TOOL_NAMES.contains(&name)
}

/// Extra context for a call. The chat gives its conversation, so Sourcebooks keeps one session per
/// conversation (ADR-154).
#[derive(Debug, Clone, Copy, Default)]
pub struct CallContext {
    pub conversation: Option<Uuid>,
}

/// Structured content beyond this many bytes is left out of a Sourcebooks result.
#[cfg(feature = "rag")]
const MAX_STRUCTURED_BYTES: usize = 200_000;

/// Who is calling: a token's owner, with the role they have right now (it is read on every request,
/// so a demotion applies to the next call).
#[derive(Debug, Clone)]
pub struct AgentActor {
    pub token_id: Uuid,
    pub user_id: Uuid,
    pub role: Role,
    pub tool_set: AgentToolSet,
    /// What the token may do (ADR-146). Write tools also need a DM owner, checked again under the
    /// write lock.
    pub scopes: AgentScopes,
    /// Where the actor's authority comes from.
    pub channel: Channel,
}

/// How an actor is authorized to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// An API token (`/mcp`): checked against the token row and the `agent_access` switch.
    Token,
    /// The built-in chat (ADR-150): the DM's own session, with the scopes the actor carries.
    /// Checked against that session and the account's role under the write lock; the
    /// `agent_access` switch does not apply. `session` is the session's token hash.
    Assistant { session: [u8; 32] },
}

impl AgentActor {
    pub fn viewer(&self) -> Viewer {
        Viewer::new(self.user_id, self.role)
    }

    pub fn is_dm(&self) -> bool {
        self.role == Role::Dm
    }
}

/// What a tool hands back to the model.
#[derive(Debug, Clone)]
pub struct ToolOutput {
    text: String,
    structured: Option<Value>,
    subject: Option<ToolSubject>,
    /// A Sourcebooks result for the chat's card (ADR-154); always `None` in a build without the module.
    card: Option<Value>,
}

/// What a tool looked up: the one page or map a result is about (ADR-149). The built-in chat shows
/// it as a step line. Built only from the projected view a tool already produced, so its label
/// is the title this viewer may see; never from the model's arguments or text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSubject {
    kind: SubjectKind,
    id: Uuid,
    label: String,
}

/// Whether a [`ToolSubject`] is a page or a map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubjectKind {
    Page,
    Map,
}

impl ToolSubject {
    pub(super) fn new(kind: SubjectKind, id: Uuid, label: &str) -> Self {
        Self {
            kind,
            id,
            label: label.to_owned(),
        }
    }

    pub fn kind(&self) -> SubjectKind {
        self.kind
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    /// The title, as the viewer sees it.
    pub fn label(&self) -> &str {
        &self.label
    }
}

impl ToolOutput {
    /// The text the model reads.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The page or map this result is about, for the tools that have exactly one (`get_page`,
    /// `get_map`). Absent for every other tool.
    pub fn subject(&self) -> Option<&ToolSubject> {
        self.subject.as_ref()
    }

    /// The Sourcebooks result as the chat stores it on a card. Only the chat asks for it.
    pub fn card(&self) -> Option<&Value> {
        self.card.as_ref()
    }

    /// Marks the result as about one page or map, taken from the projected view it was built from.
    pub(super) fn with_subject(mut self, subject: ToolSubject) -> Self {
        self.subject = Some(subject);
        self
    }

    /// The same result as a JSON object, for clients that want it.
    pub fn structured(&self) -> Option<&Value> {
        self.structured.as_ref()
    }

    /// A fixed confirmation for an action with nothing to read back (trash, delete). It carries
    /// no world content: only text the server wrote.
    pub fn ack(text: &'static str) -> Self {
        Self {
            text: text.to_owned(),
            structured: None,
            subject: None,
            card: None,
        }
    }

    /// A projected object as JSON, exactly as the REST API sends it. The text is the JSON too.
    pub fn from_projected<T: Serialize>(projected: &Projected<T>) -> Result<Self, ToolError> {
        let value = serde_json::to_value(projected.get()).map_err(|_| ToolError::Internal)?;
        Ok(Self {
            text: value.to_string(),
            structured: Some(wrap_object("items", value)),
            subject: None,
            card: None,
        })
    }

    /// A projected list or object as JSON under `key` (structured content is always an object).
    pub fn from_projected_under<T: Serialize>(
        key: &str,
        projected: &Projected<T>,
    ) -> Result<Self, ToolError> {
        let value = serde_json::to_value(projected.get()).map_err(|_| ToolError::Internal)?;
        let wrapped = wrap_object(key, value);
        Ok(Self {
            text: wrapped.to_string(),
            structured: Some(wrapped),
            subject: None,
            card: None,
        })
    }

    /// Text a domain renderer made from `projected` (Lore Markdown), with no structured part.
    pub fn from_rendered<T>(projected: &Projected<T>, render: impl FnOnce(&Projected<T>) -> String) -> Self {
        Self {
            text: render(projected),
            structured: None,
            subject: None,
            card: None,
        }
    }

    /// Both: Markdown text and the projected object itself as structured content.
    pub fn from_rendered_with_data<T: Serialize>(
        key: &str,
        projected: &Projected<T>,
        render: impl FnOnce(&Projected<T>) -> String,
    ) -> Result<Self, ToolError> {
        let value = serde_json::to_value(projected.get()).map_err(|_| ToolError::Internal)?;
        Ok(Self {
            text: render(projected),
            structured: Some(wrap_object(key, value)),
            subject: None,
            card: None,
        })
    }

    /// Adds one top-level field to the structured part (a fact about the token, not world content).
    pub fn with_field(mut self, key: &str, value: Value) -> Self {
        if let Some(Value::Object(map)) = &mut self.structured {
            map.insert(key.to_owned(), value);
        }
        self
    }
}

#[cfg(feature = "rag")]
impl ToolOutput {
    /// A Sourcebooks result. The grant proves a DM's own session and the sealed `RagView` bound
    /// proves the type, so this is the only way the module's content reaches a tool result.
    pub(super) fn from_rag<T: Serialize + loreforge_domain::rag::RagView>(
        grant: &loreforge_domain::rag::RagGrant,
        view: T,
        key: &str,
        render: impl FnOnce(&T, bool) -> String,
        with_card: bool,
    ) -> Result<Self, ToolError> {
        let projected = loreforge_domain::rag::project_rag(grant, view);
        let value = serde_json::to_value(projected.get()).map_err(|_| ToolError::Internal)?;
        // A card the chat cannot store (over its size cap) is not a card: the model then gets the
        // longer text and no "the DM sees it on a card" note.
        let with_card = with_card && crate::repo::chat::card_json(&value).is_some();
        let text = render(projected.get(), with_card);
        let structured =
            (value.to_string().len() <= MAX_STRUCTURED_BYTES).then(|| wrap_object(key, value.clone()));
        Ok(Self {
            text,
            structured,
            subject: None,
            card: with_card.then_some(value),
        })
    }

    /// Adds fixed text the server wrote (not from the library) to the end of the model's text.
    pub(super) fn with_note(mut self, note: &str) -> Self {
        self.text.push('\n');
        self.text.push_str(note);
        self
    }
}

fn wrap_object(key: &str, value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(map),
        other => {
            let mut map = Map::new();
            map.insert(key.to_owned(), other);
            Value::Object(map)
        }
    }
}

/// Why a tool call failed. The messages are fixed texts the model may read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolError {
    /// The object does not exist or the viewer may not see it: one message for both (INV-4).
    #[error("Not found: it does not exist, or you cannot see it.")]
    NotFound,
    /// The arguments are wrong in a way the model can fix.
    #[error("{0}")]
    InvalidArgs(String),
    /// No such tool, or it is not offered to this token.
    #[error("Unknown tool.")]
    UnknownTool,
    /// The page or relation changed since the agent read it; it should re-read and retry.
    #[error(
        "The item changed (current version {current_version}). Re-read it, apply your change to the current content and retry."
    )]
    VersionConflict { current_version: i64 },
    /// The change would show content to players, which needs the `publish` scope.
    #[error(
        "This change would show content to players. It needs a token with the publish scope. Affected: {}.",
        .kinds.join(", ")
    )]
    NeedsPublishScope { kinds: Vec<String> },
    /// The tool layer refused because the change would alter what players see, and the actor may
    /// not publish. Reads like `InvalidArgs` to a model; the built-in chat turns it into a
    /// confirmation card (ADR-150). The message is the same text `InvalidArgs` used to carry.
    #[error("{message}")]
    PublishRefusal { message: String },
    /// The Sourcebooks service is writing another answer.
    #[cfg(feature = "rag")]
    #[error("Sourcebooks is busy with another request. Wait a moment and try again.")]
    Busy,
    /// The Sourcebooks service is not answering.
    #[cfg(feature = "rag")]
    #[error(
        "Sourcebooks is not available right now: its service is not answering. Try again later; do not retry in a loop."
    )]
    Unavailable,
    /// Something broke on the server; the details are logged, never sent.
    #[error("Something went wrong on the server. Try again later.")]
    Internal,
}

impl ToolError {
    /// Whether the call was refused only because it would change what players see (a refusal a
    /// publish right would lift). Typed: nothing matches on message text.
    pub fn is_publish_refusal(&self) -> bool {
        matches!(self, Self::NeedsPublishScope { .. } | Self::PublishRefusal { .. })
    }
}

impl From<ApiError> for ToolError {
    fn from(err: ApiError) -> Self {
        err.log_source();
        if err.status() == axum::http::StatusCode::NOT_FOUND {
            Self::NotFound
        } else if err.status().is_server_error() {
            Self::Internal
        } else {
            let message = match err.field() {
                Some(field) => format!("{field}: {}", err.message()),
                None => err.message().to_owned(),
            };
            if err.code() == "needs_publish_scope" {
                Self::PublishRefusal { message }
            } else {
                Self::InvalidArgs(message)
            }
        }
    }
}

impl From<sqlx::Error> for ToolError {
    fn from(err: sqlx::Error) -> Self {
        ApiError::from(err).into()
    }
}

#[cfg(all(test, feature = "rag"))]
#[allow(clippy::unwrap_used)]
mod rag_output_tests {
    use loreforge_domain::accounts::Role;
    use loreforge_domain::rag::{RagEntitySummary, RagEntityView, RagProvenance, authorize_rag};
    use loreforge_domain::rag_text::entity_text;
    use loreforge_domain::viewer::Viewer;
    use uuid::Uuid;

    use super::ToolOutput;

    fn entity(text_len: usize) -> RagEntityView {
        RagEntityView {
            entity: RagEntitySummary {
                id: "e".to_owned(),
                name: "Ash".to_owned(),
                kind: "creature".to_owned(),
                cr: None,
                provenance: RagProvenance::Digital,
                needs_review: false,
                pages: vec![1],
                source_pdf: "b.pdf".to_owned(),
                book_id: "b".to_owned(),
                exportable: false,
            },
            text: "x".repeat(text_len),
            citation: "[b.pdf p.1]".to_owned(),
        }
    }

    #[test]
    fn structured_content_over_the_bound_is_left_out_but_the_text_stays_capped() {
        let grant = authorize_rag(&Viewer::new(Uuid::now_v7(), Role::Dm)).unwrap();
        let big = ToolOutput::from_rag(
            &grant,
            entity(250_000),
            "entity",
            |v, _| entity_text(v, 20_000),
            false,
        )
        .unwrap();
        assert!(big.structured.is_none());
        assert!(big.text.chars().count() < 20_600);
        let small = ToolOutput::from_rag(
            &grant,
            entity(1_000),
            "entity",
            |v, _| entity_text(v, 20_000),
            false,
        )
        .unwrap();
        assert!(small.structured.is_some());
    }
}
