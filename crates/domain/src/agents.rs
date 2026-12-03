//! AI agent access (ADR-144, ADR-146): tokens that let an agent read the wiki as its owner (and, for
//! a DM's token with the `write` scope, edit it), and
//! the views that list them. Token lists are account data, never world content: a person sees
//! only their own tokens, and DMs see everyone's in the admin view. The secret itself is returned
//! once, when the token is created, and is never part of a list.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::accounts::{NotPermitted, Role};
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// How many tokens one account may hold at a time.
pub const MAX_AGENT_TOKENS_PER_USER: usize = 20;

/// The lifetimes a new token may have, in days.
pub const AGENT_TOKEN_LIFETIMES_DAYS: [u32; 3] = [30, 90, 365];

/// Scope names as stored in `api_tokens.scopes` (a sorted JSON array).
pub const SCOPE_READ: &str = "read";
pub const SCOPE_WRITE: &str = "write";
pub const SCOPE_PUBLISH: &str = "publish";

/// What a token may do. `read` is every token's; `write` creates and edits content (always
/// starting DM-only) and `publish` may widen who sees something. Only a DM's token can hold the
/// last two, and the owner's role is checked again on every call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum AgentScope {
    Read,
    Write,
    Publish,
}

impl AgentScope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => SCOPE_READ,
            Self::Write => SCOPE_WRITE,
            Self::Publish => SCOPE_PUBLISH,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            SCOPE_READ => Some(Self::Read),
            SCOPE_WRITE => Some(Self::Write),
            SCOPE_PUBLISH => Some(Self::Publish),
            _ => None,
        }
    }
}

/// A scope that only DMs may hold was asked for by (or held for) someone who is not a DM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("only a DM can hold the write or publish scope")]
pub struct ScopeRoleError;

/// A token's scopes. Always contains `read`, and `publish` implies `write`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentScopes(BTreeSet<AgentScope>);

impl AgentScopes {
    pub fn read_only() -> Self {
        Self(BTreeSet::from([AgentScope::Read]))
    }

    /// The scopes a request asks for, completed: `read` is added, `publish` adds `write`.
    pub fn normalize(requested: &[AgentScope]) -> Self {
        let mut set: BTreeSet<AgentScope> = requested.iter().copied().collect();
        set.insert(AgentScope::Read);
        if set.contains(&AgentScope::Publish) {
            set.insert(AgentScope::Write);
        }
        Self(set)
    }

    /// Reads the stored JSON array. Fails closed: unknown names are ignored and anything that is
    /// not a JSON array of strings means read-only. It never grants more than the row says.
    pub fn from_stored(json: &str) -> Self {
        match serde_json::from_str::<Vec<String>>(json) {
            Ok(names) => {
                let scopes: Vec<AgentScope> =
                    names.iter().filter_map(|name| AgentScope::parse(name)).collect();
                Self::normalize(&scopes)
            }
            Err(_) => Self::read_only(),
        }
    }

    /// The sorted JSON array stored in the database.
    pub fn to_json(&self) -> String {
        let names: Vec<&str> = self.0.iter().map(|scope| scope.as_str()).collect();
        serde_json::to_string(&names).expect("a string array serializes")
    }

    pub fn has(&self, scope: AgentScope) -> bool {
        self.0.contains(&scope)
    }

    pub fn iter(&self) -> impl Iterator<Item = AgentScope> + '_ {
        self.0.iter().copied()
    }

    /// `write` and `publish` belong to DMs only.
    pub fn permits_role(&self, role: Role) -> Result<(), ScopeRoleError> {
        if role != Role::Dm && (self.has(AgentScope::Write) || self.has(AgentScope::Publish)) {
            Err(ScopeRoleError)
        } else {
            Ok(())
        }
    }
}

/// Which tools a token's agent is offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum AgentToolSet {
    Full,
    Minimal,
}

impl AgentToolSet {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Minimal => "minimal",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "full" => Some(Self::Full),
            "minimal" => Some(Self::Minimal),
            _ => None,
        }
    }
}

/// A token name was empty or too long.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("token names are 1–60 characters")]
pub struct InvalidTokenName;

/// A validated token name: trimmed, 1–60 characters, no control characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTokenName(String);

impl AgentTokenName {
    pub fn parse(raw: &str) -> Result<Self, InvalidTokenName> {
        let value = raw.trim();
        let length = value.chars().count();
        if (1..=60).contains(&length) && !value.chars().any(char::is_control) {
            Ok(Self(value.to_owned()))
        } else {
            Err(InvalidTokenName)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A token as loaded by the server (never carries the secret or its hash).
#[derive(Debug, Clone)]
pub struct AgentTokenRecord {
    pub id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub scopes: Vec<String>,
    pub tool_set: AgentToolSet,
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    pub last_used_at: Option<OffsetDateTime>,
    /// `Some(host)` for an OAuth grant (ADR-151): the first redirect host of its client.
    /// `expires_at` is then the grant's end (its refresh horizon), not the access token's.
    pub oauth_redirect_host: Option<String>,
}

/// A token together with its owner, for the DM's admin view.
#[derive(Debug, Clone)]
pub struct AdminAgentTokenRecord {
    pub token: AgentTokenRecord,
    pub owner_username: String,
    pub owner_display_name: String,
}

/// What a listed credential is: a token the person pasted into an agent, or an app they connected
/// through OAuth (ADR-151).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum AgentTokenKind {
    Token,
    Oauth,
}

/// One of the viewer's own tokens.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AgentTokenView {
    pub id: Uuid,
    /// A token's label, or a connected app's name.
    pub name: String,
    pub kind: AgentTokenKind,
    /// The host an OAuth app returns to (connected apps only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect_host: Option<String>,
    pub scopes: Vec<String>,
    pub tool_set: AgentToolSet,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_used_at: Option<OffsetDateTime>,
    /// Whether the token has run out (expired tokens stay listed until housekeeping removes them).
    pub expired: bool,
}

/// The viewer's own tokens and whether agent access is switched on.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AgentTokenListView {
    pub enabled: bool,
    pub tokens: Vec<AgentTokenView>,
}

/// A freshly created token with its secret, which is shown only in this response.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct CreatedAgentTokenView {
    pub token: AgentTokenView,
    pub secret: String,
}

/// Who owns a token.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AgentTokenOwnerView {
    pub id: Uuid,
    pub username: String,
    pub display_name: String,
}

/// A token and its owner, as shown to DMs.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AdminAgentTokenView {
    #[serde(flatten)]
    pub token: AgentTokenView,
    pub owner: AgentTokenOwnerView,
}

/// The DM's view of agent access: the switch and every token.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AgentAccessView {
    pub enabled: bool,
    pub tokens: Vec<AdminAgentTokenView>,
}

fn token_view(record: &AgentTokenRecord, now: OffsetDateTime) -> AgentTokenView {
    AgentTokenView {
        id: record.id,
        name: record.name.clone(),
        kind: if record.oauth_redirect_host.is_some() {
            AgentTokenKind::Oauth
        } else {
            AgentTokenKind::Token
        },
        redirect_host: record.oauth_redirect_host.clone(),
        scopes: record.scopes.clone(),
        tool_set: record.tool_set,
        created_at: record.created_at,
        expires_at: record.expires_at,
        last_used_at: record.last_used_at,
        expired: record.expires_at <= now,
    }
}

/// The viewer's own tokens. Refuses any token that belongs to someone else.
pub fn project_own_agent_tokens(
    viewer: &Viewer,
    enabled: bool,
    records: &[AgentTokenRecord],
    now: OffsetDateTime,
) -> Result<Projected<AgentTokenListView>, NotPermitted> {
    if records.iter().any(|record| record.user_id != viewer.user_id) {
        return Err(NotPermitted);
    }
    Ok(Projected::new(AgentTokenListView {
        enabled,
        tokens: records.iter().map(|record| token_view(record, now)).collect(),
    }))
}

/// A token the viewer just created, with its one-time secret.
pub fn project_created_agent_token(
    viewer: &Viewer,
    record: &AgentTokenRecord,
    secret: String,
    now: OffsetDateTime,
) -> Result<Projected<CreatedAgentTokenView>, NotPermitted> {
    if record.user_id != viewer.user_id {
        return Err(NotPermitted);
    }
    Ok(Projected::new(CreatedAgentTokenView {
        token: token_view(record, now),
        secret,
    }))
}

/// Every token and the switch, for DMs.
pub fn project_agent_access(
    viewer: &Viewer,
    enabled: bool,
    records: &[AdminAgentTokenRecord],
    now: OffsetDateTime,
) -> Result<Projected<AgentAccessView>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(AgentAccessView {
        enabled,
        tokens: records
            .iter()
            .map(|record| AdminAgentTokenView {
                token: token_view(&record.token, now),
                owner: AgentTokenOwnerView {
                    id: record.token.user_id,
                    username: record.owner_username.clone(),
                    display_name: record.owner_display_name.clone(),
                },
            })
            .collect(),
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::accounts::Role;

    fn record(user_id: Uuid, expires_at: OffsetDateTime) -> AgentTokenRecord {
        AgentTokenRecord {
            id: Uuid::now_v7(),
            user_id,
            name: "Claude".into(),
            scopes: vec![SCOPE_READ.into()],
            tool_set: AgentToolSet::Full,
            created_at: OffsetDateTime::UNIX_EPOCH,
            expires_at,
            last_used_at: None,
            oauth_redirect_host: None,
        }
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(AgentTokenName::parse("  Claude  ").unwrap().as_str(), "Claude");
        assert!(AgentTokenName::parse("   ").is_err());
        assert!(AgentTokenName::parse(&"x".repeat(60)).is_ok());
        assert!(AgentTokenName::parse(&"x".repeat(61)).is_err());
        assert!(AgentTokenName::parse("a\nb").is_err());
    }

    #[test]
    fn people_see_only_their_own_tokens() {
        let me = Viewer::new(Uuid::now_v7(), Role::Player);
        let other = Uuid::now_v7();
        let later = OffsetDateTime::UNIX_EPOCH + time::Duration::days(1);
        assert!(
            project_own_agent_tokens(
                &me,
                true,
                &[record(me.user_id, later)],
                OffsetDateTime::UNIX_EPOCH
            )
            .is_ok()
        );
        assert!(
            project_own_agent_tokens(&me, true, &[record(other, later)], OffsetDateTime::UNIX_EPOCH).is_err()
        );
        assert!(
            project_created_agent_token(
                &me,
                &record(other, later),
                "lf_x".into(),
                OffsetDateTime::UNIX_EPOCH
            )
            .is_err()
        );
    }

    #[test]
    fn expiry_is_computed_against_now() {
        let me = Viewer::new(Uuid::now_v7(), Role::Dm);
        let at = OffsetDateTime::UNIX_EPOCH + time::Duration::days(1);
        let list = project_own_agent_tokens(&me, true, &[record(me.user_id, at)], at).unwrap();
        assert!(list.get().tokens[0].expired);
        let list = project_own_agent_tokens(
            &me,
            true,
            &[record(me.user_id, at)],
            at - time::Duration::seconds(1),
        )
        .unwrap();
        assert!(!list.get().tokens[0].expired);
    }

    #[test]
    fn only_dms_get_the_admin_view() {
        let owner = Uuid::now_v7();
        let admin = AdminAgentTokenRecord {
            token: record(owner, OffsetDateTime::UNIX_EPOCH),
            owner_username: "mira".into(),
            owner_display_name: "Mira".into(),
        };
        let player = Viewer::new(owner, Role::Player);
        let dm = Viewer::new(Uuid::now_v7(), Role::Dm);
        let now = OffsetDateTime::UNIX_EPOCH;
        assert!(project_agent_access(&player, true, std::slice::from_ref(&admin), now).is_err());
        let view = project_agent_access(&dm, true, &[admin], now).unwrap();
        assert_eq!(view.get().tokens[0].owner.username, "mira");
        let json = serde_json::to_value(view.get()).unwrap();
        assert_eq!(json["tokens"][0]["toolSet"], "full");
        assert_eq!(json["tokens"][0]["owner"]["displayName"], "Mira");
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    #[test]
    fn normalize_adds_read_and_write_for_publish() {
        let scopes = AgentScopes::normalize(&[AgentScope::Publish]);
        assert_eq!(scopes.to_json(), r#"["read","write","publish"]"#);
        assert_eq!(AgentScopes::normalize(&[]).to_json(), r#"["read"]"#);
        let twice = AgentScopes::normalize(&[AgentScope::Write, AgentScope::Write]);
        assert_eq!(twice.to_json(), r#"["read","write"]"#);
    }

    #[test]
    fn stored_scopes_fail_closed() {
        assert_eq!(AgentScopes::from_stored("not json"), AgentScopes::read_only());
        assert_eq!(
            AgentScopes::from_stored(r#"{"write":true}"#),
            AgentScopes::read_only()
        );
        assert_eq!(
            AgentScopes::from_stored(r#"["admin","root"]"#),
            AgentScopes::read_only()
        );
        assert!(AgentScopes::from_stored(r#"["write","admin"]"#).has(AgentScope::Write));
        assert!(!AgentScopes::from_stored(r#"["write"]"#).has(AgentScope::Publish));
        assert_eq!(
            AgentScopes::from_stored(r#"["publish"]"#).to_json(),
            r#"["read","write","publish"]"#
        );
    }

    #[test]
    fn only_dms_hold_write_scopes() {
        let write = AgentScopes::normalize(&[AgentScope::Write]);
        assert!(write.permits_role(Role::Dm).is_ok());
        assert_eq!(write.permits_role(Role::Player), Err(ScopeRoleError));
        assert!(AgentScopes::read_only().permits_role(Role::Player).is_ok());
    }
}
