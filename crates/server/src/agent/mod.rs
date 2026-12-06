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

pub use tools::{ToolDef, call_tool, read_resource, tool_defs, tools_for};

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
}

impl ToolOutput {
    /// The text the model reads.
    pub fn text(&self) -> &str {
        &self.text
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
        }
    }

    /// A projected object as JSON, exactly as the REST API sends it. The text is the JSON too.
    pub fn from_projected<T: Serialize>(projected: &Projected<T>) -> Result<Self, ToolError> {
        let value = serde_json::to_value(projected.get()).map_err(|_| ToolError::Internal)?;
        Ok(Self {
            text: value.to_string(),
            structured: Some(wrap_object("items", value)),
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
        })
    }

    /// Text a domain renderer made from `projected` (Lore Markdown), with no structured part.
    pub fn from_rendered<T>(projected: &Projected<T>, render: impl FnOnce(&Projected<T>) -> String) -> Self {
        Self {
            text: render(projected),
            structured: None,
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
    /// Something broke on the server; the details are logged, never sent.
    #[error("Something went wrong on the server. Try again later.")]
    Internal,
}

impl From<ApiError> for ToolError {
    fn from(err: ApiError) -> Self {
        err.log_source();
        if err.status() == axum::http::StatusCode::NOT_FOUND {
            Self::NotFound
        } else if err.status().is_server_error() {
            Self::Internal
        } else {
            Self::InvalidArgs(match err.field() {
                Some(field) => format!("{field}: {}", err.message()),
                None => err.message().to_owned(),
            })
        }
    }
}

impl From<sqlx::Error> for ToolError {
    fn from(err: sqlx::Error) -> Self {
        ApiError::from(err).into()
    }
}
