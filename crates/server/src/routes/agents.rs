//! AI agent access (ADR-144, ADR-146): tokens that let an agent read the wiki as its owner (a DM's
//! can also hold the write and publish scopes), and the
//! DM's switch that turns the feature on. People manage their own tokens; DMs also see and revoke
//! everyone's. A secret is shown once, when its token is created.

use axum::extract::State;
use loreforge_domain::agents::{
    AGENT_TOKEN_LIFETIMES_DAYS, AdminAgentTokenRecord, AgentAccessView, AgentScope, AgentScopes,
    AgentTokenListView, AgentTokenName, AgentTokenRecord, AgentToolSet, CreatedAgentTokenView,
    MAX_AGENT_TOKENS_PER_USER, project_agent_access, project_created_agent_token, project_own_agent_tokens,
};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use sqlx::SqliteConnection;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::tokens::{Token, agent_secret};
use crate::auth::{AuthSession, RequireDm};
use crate::clock::{DAY_MS, datetime};
use crate::http::{ApiError, ApiJson, ApiPath, NoContent, Reply};
use crate::repo::api_tokens::{AdminTokenRow, TokenRow};
use crate::repo::{api_tokens, modules};
use crate::services::accounts::{begin_account_write, begin_account_write_with_role, begin_dm_write};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(list_agent_tokens, create_agent_token))
        .routes(api_routes!(revoke_agent_token))
        .routes(api_routes!(get_agent_access, set_agent_access))
        .routes(api_routes!(revoke_any_agent_token))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateAgentTokenRequest {
    /// A label for the token, 1–60 characters.
    pub name: String,
    /// How long the token works: 30, 90 or 365 days.
    pub expires_in_days: u32,
    pub tool_set: AgentToolSet,
    /// What the token may do. Absent means read only. `write` and `publish` are for DMs; `read`
    /// is always included and `publish` includes `write`.
    #[serde(default)]
    pub scopes: Option<Vec<AgentScope>>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetAgentAccessRequest {
    pub enabled: bool,
}

fn forbidden(_: loreforge_domain::accounts::NotPermitted) -> ApiError {
    ApiError::forbidden()
}

fn scope_refused() -> ApiError {
    ApiError::invalid_field(
        "invalid_token_scope",
        "Only a DM can create a token that writes or publishes.",
        "scopes",
    )
}

/// What a row says about OAuth: the end of the grant and the hosts its client returns to.
struct GrantInfo {
    client_id: Option<Uuid>,
    grant_expires_at: Option<i64>,
    redirect_uris: Option<String>,
}

/// Every host the client registered a redirect URI for, in order and without repeats, joined with
/// ", ". The grant does not record which one the code went to, so the list names them all.
fn redirect_hosts(redirect_uris: Option<&str>) -> String {
    let mut hosts: Vec<String> = Vec::new();
    for uri in redirect_uris
        .and_then(|json| serde_json::from_str::<Vec<String>>(json).ok())
        .unwrap_or_default()
    {
        if let Ok(url) = url::Url::parse(&uri) {
            let host = loreforge_domain::oauth::redirect_host(&url);
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
    }
    hosts.join(", ")
}

#[allow(clippy::too_many_arguments)]
fn record(
    id: Uuid,
    user_id: Uuid,
    name: String,
    scopes: &str,
    tool_set: &str,
    created_at: i64,
    expires_at: i64,
    last_used_at: Option<i64>,
    grant: GrantInfo,
) -> Result<AgentTokenRecord, ApiError> {
    // A grant lasts until its refresh horizon; its access token only lives an hour.
    let (expires_at, oauth_redirect_host) = match (grant.client_id, grant.grant_expires_at) {
        (Some(_), Some(until)) => (until, Some(redirect_hosts(grant.redirect_uris.as_deref()))),
        _ => (expires_at, None),
    };
    Ok(AgentTokenRecord {
        id,
        user_id,
        name,
        scopes: serde_json::from_str(scopes).map_err(ApiError::internal)?,
        tool_set: AgentToolSet::parse(tool_set)
            .ok_or_else(|| ApiError::internal("token with an unknown tool set"))?,
        created_at: datetime(created_at),
        expires_at: datetime(expires_at),
        last_used_at: last_used_at.map(datetime),
        oauth_redirect_host,
    })
}

fn own_record(row: TokenRow) -> Result<AgentTokenRecord, ApiError> {
    record(
        row.id,
        row.user_id,
        row.name,
        &row.scopes,
        &row.tool_set,
        row.created_at,
        row.expires_at,
        row.last_used_at,
        GrantInfo {
            client_id: row.client_id,
            grant_expires_at: row.grant_expires_at,
            redirect_uris: row.redirect_uris,
        },
    )
}

fn admin_record(row: AdminTokenRow) -> Result<AdminAgentTokenRecord, ApiError> {
    Ok(AdminAgentTokenRecord {
        token: record(
            row.id,
            row.user_id,
            row.name,
            &row.scopes,
            &row.tool_set,
            row.created_at,
            row.expires_at,
            row.last_used_at,
            GrantInfo {
                client_id: row.client_id,
                grant_expires_at: row.grant_expires_at,
                redirect_uris: row.redirect_uris,
            },
        )?,
        owner_username: row.owner_username,
        owner_display_name: row.owner_display_name,
    })
}

async fn access_view(
    conn: &mut SqliteConnection,
    auth: &AuthSession,
    now: i64,
) -> Result<Reply<AgentAccessView>, ApiError> {
    let enabled = modules::agent_access_enabled(&mut *conn).await?;
    let rows = api_tokens::list_all(&mut *conn).await?;
    let records = rows
        .into_iter()
        .map(admin_record)
        .collect::<Result<Vec<_>, _>>()?;
    project_agent_access(&auth.viewer(), enabled, &records, datetime(now))
        .map(Reply::ok)
        .map_err(forbidden)
}

/// The signed-in user's own agent tokens, and whether agent access is switched on.
#[utoipa::path(
    get, path = "/account/agent-tokens", tag = "agents", operation_id = "listAgentTokens",
    security(("session" = [])),
    responses(
        (status = 200, description = "The user's own tokens, newest first. Secrets are never listed.", body = AgentTokenListView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
    ),
)]
pub async fn list_agent_tokens(
    State(state): State<AppState>,
    auth: AuthSession,
) -> Result<Reply<AgentTokenListView>, ApiError> {
    let now = state.clock.now_ms();
    let enabled = modules::agent_access_enabled(&state.db.reader).await?;
    let rows = api_tokens::list_for_user(&state.db.reader, auth.user_id).await?;
    let records = rows.into_iter().map(own_record).collect::<Result<Vec<_>, _>>()?;
    project_own_agent_tokens(&auth.viewer(), enabled, &records, datetime(now))
        .map(Reply::ok)
        .map_err(forbidden)
}

/// Creates an agent token (read only unless `scopes` asks for more, which only a DM may). The secret is shown only in this response.
#[utoipa::path(
    post, path = "/account/agent-tokens", tag = "agents", operation_id = "createAgentToken",
    security(("session" = [])),
    request_body = CreateAgentTokenRequest,
    responses(
        (status = 201, description = "The token and its one-time secret.", body = CreatedAgentTokenView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 409, description = "Agent access is switched off, or the user already has 20 tokens.", body = ErrorEnvelope),
        (status = 422, description = "The name, lifetime or scopes are invalid, or a non-DM asked for write or publish.", body = ErrorEnvelope),
    ),
)]
pub async fn create_agent_token(
    State(state): State<AppState>,
    auth: AuthSession,
    ApiJson(request): ApiJson<CreateAgentTokenRequest>,
) -> Result<Reply<CreatedAgentTokenView>, ApiError> {
    let name = AgentTokenName::parse(&request.name).map_err(|_| {
        ApiError::invalid_field("invalid_token_name", "Token names are 1–60 characters.", "name")
    })?;
    if !AGENT_TOKEN_LIFETIMES_DAYS.contains(&request.expires_in_days) {
        return Err(ApiError::invalid_field(
            "invalid_token_expiry",
            "Tokens last 30, 90 or 365 days.",
            "expiresInDays",
        ));
    }
    let scopes = AgentScopes::normalize(request.scopes.as_deref().unwrap_or_default());
    scopes.permits_role(auth.role).map_err(|_| scope_refused())?;
    let id = Uuid::now_v7();
    let token = Token::generate();
    let now = state.clock.now_ms();
    let expires_at = now + i64::from(request.expires_in_days) * DAY_MS;
    let (mut tx, live_role) = begin_account_write_with_role(&state, &auth).await?;
    // The role under the write lock: a DM demoted while this request queued gets no write scope.
    scopes.permits_role(live_role).map_err(|_| scope_refused())?;
    if !modules::agent_access_enabled(&mut *tx).await? {
        return Err(ApiError::conflict(
            "agent_access_disabled",
            "AI agent access is switched off. Ask your DM to turn it on.",
        ));
    }
    let held = api_tokens::count_for_user(&mut *tx, auth.user_id).await?;
    if usize::try_from(held).unwrap_or(usize::MAX) >= MAX_AGENT_TOKENS_PER_USER {
        return Err(ApiError::conflict(
            "agent_token_limit",
            "You already have 20 agent tokens. Revoke one before creating another.",
        ));
    }
    api_tokens::insert(
        &mut tx,
        id,
        auth.user_id,
        name.as_str(),
        &token.hash(),
        &scopes.to_json(),
        request.tool_set.as_str(),
        now,
        expires_at,
    )
    .await?;
    let row = api_tokens::find(&mut *tx, id)
        .await?
        .ok_or_else(|| ApiError::internal("token vanished after insert"))?;
    tx.commit().await?;
    let record = own_record(row)?;
    project_created_agent_token(&auth.viewer(), &record, agent_secret(&token), datetime(now))
        .map(Reply::created)
        .map_err(forbidden)
}

/// Revokes one of the user's own agent tokens; it stops working at once.
#[utoipa::path(
    delete, path = "/account/agent-tokens/{id}", tag = "agents", operation_id = "revokeAgentToken",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Token id")),
    responses(
        (status = 204, description = "Revoked."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 404, description = "No such token among the user's own.", body = ErrorEnvelope),
    ),
)]
pub async fn revoke_agent_token(
    State(state): State<AppState>,
    auth: AuthSession,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    let mut tx = begin_account_write(&state, &auth).await?;
    if !api_tokens::delete_own(&mut tx, id, auth.user_id).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    Ok(NoContent::new())
}

/// The agent-access switch and every account's tokens (DM only).
#[utoipa::path(
    get, path = "/admin/agent-access", tag = "agents", operation_id = "getAgentAccess",
    security(("session" = [])),
    responses(
        (status = 200, description = "The switch and every token with its owner.", body = AgentAccessView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs administer agent access.", body = ErrorEnvelope),
    ),
)]
pub async fn get_agent_access(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<AgentAccessView>, ApiError> {
    let mut conn = state.db.reader.acquire().await?;
    access_view(&mut conn, &auth, state.clock.now_ms()).await
}

/// Switches agent access on or off (DM only). Tokens are kept while it is off but do not work.
#[utoipa::path(
    put, path = "/admin/agent-access", tag = "agents", operation_id = "setAgentAccess",
    security(("session" = [])),
    request_body = SetAgentAccessRequest,
    responses(
        (status = 200, description = "The switch and every token with its owner.", body = AgentAccessView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs administer agent access.", body = ErrorEnvelope),
    ),
)]
pub async fn set_agent_access(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<SetAgentAccessRequest>,
) -> Result<Reply<AgentAccessView>, ApiError> {
    let now = state.clock.now_ms();
    let mut tx = begin_dm_write(&state, &auth).await?;
    modules::set_agent_access(&mut tx, request.enabled, now).await?;
    let reply = access_view(&mut tx, &auth, now).await?;
    tx.commit().await?;
    tracing::info!(user = %auth.user_id, enabled = request.enabled, "agent access switched");
    Ok(reply)
}

/// Revokes any account's agent token (DM only).
#[utoipa::path(
    delete, path = "/admin/agent-tokens/{id}", tag = "agents", operation_id = "revokeAnyAgentToken",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Token id")),
    responses(
        (status = 204, description = "Revoked."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs administer agent access.", body = ErrorEnvelope),
        (status = 404, description = "No such token.", body = ErrorEnvelope),
    ),
)]
pub async fn revoke_any_agent_token(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    let mut tx = begin_dm_write(&state, &auth).await?;
    if !api_tokens::delete(&mut tx, id).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    Ok(NoContent::new())
}
