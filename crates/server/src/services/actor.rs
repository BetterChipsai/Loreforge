//! Who is writing: a signed-in person, or an AI agent acting through one of their tokens
//! (ADR-146). Plain data, so the REST handlers, the MCP tools and a later in-process chat share
//! the same services without any of them knowing about the others' types.

use loreforge_domain::accounts::Role;
use loreforge_domain::agents::AgentScope;
use loreforge_domain::viewer::Viewer;
use uuid::Uuid;

use crate::agent::AgentActor;
use crate::auth::AuthSession;

/// The token a write came through. The name is kept as a snapshot, so a revision still reads
/// "via Laptop" after the token is renamed or revoked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenRef {
    pub id: Uuid,
    pub name: String,
}

/// The author of a change.
#[derive(Debug, Clone)]
pub struct WriteActor {
    /// The account that owns the change: the person, or the token's owner.
    pub user_id: Uuid,
    /// Set when an agent made the change.
    pub via: Option<TokenRef>,
    /// Whether the change may show content to players that they could not see before. A session
    /// publishes through the audience fields as before; a token needs the `publish` scope.
    pub can_widen: bool,
}

impl WriteActor {
    pub fn session(auth: &AuthSession) -> Self {
        Self {
            user_id: auth.user_id,
            via: None,
            can_widen: true,
        }
    }

    pub fn token(actor: &AgentActor, name: String) -> Self {
        Self {
            user_id: actor.user_id,
            via: Some(TokenRef {
                id: actor.token_id,
                name,
            }),
            can_widen: actor.scopes.has(AgentScope::Publish),
        }
    }

    /// Writes are always made as a DM.
    pub fn viewer(&self) -> Viewer {
        Viewer::new(self.user_id, Role::Dm)
    }
}
