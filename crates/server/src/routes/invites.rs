//! Player invites (SPEC §3): single-use links, valid for 7 days, with an optional preset display
//! name. DMs create, list and revoke them; the invited person inspects and accepts with the token.

use axum::extract::State;
use loreforge_domain::accounts::{
    CreatedInviteView, DisplayName, InviteInfoView, InviteView, MeView, Role, Username,
    project_created_invite, project_invite_info, project_invites_for_dm, validate_password,
};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::limits::ClientIp;
use crate::auth::tokens::{Token, parse_token};
use crate::auth::{RequireDm, session};
use crate::clock::{DAY_MS, datetime, now_ms};
use crate::http::{ApiError, ApiJson, ApiPath, NoContent, Reply};
use crate::repo::invites;
use crate::services::accounts::{NewAccount, begin_dm_write, insert_account, signed_in};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(list_invites, create_invite))
        .routes(api_routes!(revoke_invite))
        .routes(api_routes!(inspect_invite))
        .routes(api_routes!(accept_invite))
}

const INVITE_TTL_MS: i64 = 7 * DAY_MS;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateInviteRequest {
    pub preset_display_name: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InviteTokenRequest {
    pub token: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcceptInviteRequest {
    pub token: String,
    pub username: String,
    pub display_name: String,
    pub password: String,
}

fn invite_invalid() -> ApiError {
    ApiError::bad_request(
        "invite_invalid",
        "This invite link is no longer valid. Ask your DM for a new one.",
    )
}

fn invite_view(row: invites::InviteRow) -> InviteView {
    InviteView {
        id: row.id,
        preset_display_name: row.preset_display_name,
        created_by: row.created_by_name,
        created_at: datetime(row.created_at),
        expires_at: datetime(row.expires_at),
    }
}

/// Open invites (unused, not revoked, not expired).
#[utoipa::path(
    get, path = "/invites", tag = "invites", operation_id = "listInvites",
    security(("session" = [])),
    responses(
        (status = 200, description = "Open invites, newest first.", body = Vec<InviteView>),
        (status = 403, description = "Only DMs manage invites.", body = ErrorEnvelope),
    ),
)]
pub async fn list_invites(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<Vec<InviteView>>, ApiError> {
    let rows = invites::list_open(&state.db.reader, now_ms()).await?;
    project_invites_for_dm(&auth.viewer(), rows.into_iter().map(invite_view).collect())
        .map(Reply::ok)
        .map_err(|_| ApiError::forbidden())
}

/// Creates a single-use invite link, valid for 7 days. The link is shown only in this response.
#[utoipa::path(
    post, path = "/invites", tag = "invites", operation_id = "createInvite",
    security(("session" = [])),
    request_body = CreateInviteRequest,
    responses(
        (status = 201, description = "The invite and its one-time link.", body = CreatedInviteView),
        (status = 403, description = "Only DMs manage invites.", body = ErrorEnvelope),
        (status = 422, description = "The preset display name is invalid.", body = ErrorEnvelope),
    ),
)]
pub async fn create_invite(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<CreateInviteRequest>,
) -> Result<Reply<CreatedInviteView>, ApiError> {
    let preset = request
        .preset_display_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .map(|name| {
            DisplayName::parse(name).map_err(|_| {
                ApiError::invalid_field(
                    "invalid_display_name",
                    "Display names are 1–64 characters.",
                    "presetDisplayName",
                )
            })
        })
        .transpose()?;

    let id = Uuid::now_v7();
    let token = Token::generate();
    let now = now_ms();
    let mut tx = begin_dm_write(&state, &auth).await?;
    invites::insert(
        &mut tx,
        id,
        &token.hash(),
        preset.as_ref().map(DisplayName::as_str),
        auth.user_id,
        now,
        now + INVITE_TTL_MS,
    )
    .await?;
    let row = invites::find_row(&mut *tx, id)
        .await?
        .ok_or_else(|| ApiError::internal("invite vanished after insert"))?;
    tx.commit().await?;

    let created = CreatedInviteView {
        invite: invite_view(row),
        url: format!("{}/invite#token={}", state.config.public_origin, token.raw()),
    };
    project_created_invite(&auth.viewer(), created)
        .map(Reply::created)
        .map_err(|_| ApiError::forbidden())
}

/// Revokes an open invite so its link stops working.
#[utoipa::path(
    delete, path = "/invites/{id}", tag = "invites", operation_id = "revokeInvite",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Invite id")),
    responses(
        (status = 204, description = "Revoked."),
        (status = 403, description = "Only DMs manage invites.", body = ErrorEnvelope),
        (status = 404, description = "No open invite with this id.", body = ErrorEnvelope),
    ),
)]
pub async fn revoke_invite(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    let mut tx = begin_dm_write(&state, &auth).await?;
    if !invites::revoke(&mut tx, id, now_ms()).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    Ok(NoContent::new())
}

/// Tells the holder of an invite link whether it is valid, and any display name the DM suggested.
#[utoipa::path(
    post, path = "/invites/inspect", tag = "invites", operation_id = "inspectInvite",
    request_body = InviteTokenRequest,
    responses(
        (status = 200, description = "The invite is valid.", body = InviteInfoView),
        (status = 400, description = "The invite is not valid (unknown, used, revoked or expired).", body = ErrorEnvelope),
        (status = 429, description = "Too many attempts.", body = ErrorEnvelope),
    ),
)]
pub async fn inspect_invite(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(request): ApiJson<InviteTokenRequest>,
) -> Result<Reply<InviteInfoView>, ApiError> {
    state.limits.check_ip(ip)?;
    let hash = parse_token(&request.token).ok_or_else(invite_invalid)?;
    let invite = invites::find_open_by_token(&state.db.reader, &hash, now_ms())
        .await?
        .ok_or_else(invite_invalid)?;
    Ok(Reply::ok(project_invite_info(invite.preset_display_name)))
}

/// Creates a player account from an invite and signs the new player in.
#[utoipa::path(
    post, path = "/invites/accept", tag = "invites", operation_id = "acceptInvite",
    request_body = AcceptInviteRequest,
    responses(
        (status = 200, description = "The new player account; the session cookie is set.", body = MeView),
        (status = 400, description = "The invite is not valid.", body = ErrorEnvelope),
        (status = 409, description = "The username is taken.", body = ErrorEnvelope),
        (status = 422, description = "A field is invalid.", body = ErrorEnvelope),
        (status = 429, description = "Too many attempts.", body = ErrorEnvelope),
    ),
)]
pub async fn accept_invite(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(request): ApiJson<AcceptInviteRequest>,
) -> Result<Reply<MeView>, ApiError> {
    state.limits.check_ip(ip)?;
    let hash = parse_token(&request.token).ok_or_else(invite_invalid)?;
    let username = Username::parse(&request.username)?;
    let display_name = DisplayName::parse(&request.display_name)?;
    validate_password(&request.password)?;
    // Check the invite before spending an argon2 hash on it.
    if invites::find_open_by_token(&state.db.reader, &hash, now_ms())
        .await?
        .is_none()
    {
        return Err(invite_invalid());
    }
    let password_hash = state.passwords.hash(request.password).await?;

    let now = now_ms();
    let mut tx = state.db.write().await?;
    let invite = invites::find_open_by_token(&mut *tx, &hash, now)
        .await?
        .ok_or_else(invite_invalid)?;
    let user = insert_account(
        &mut tx,
        &NewAccount {
            username,
            display_name,
            role: Role::Player,
            password_hash,
        },
    )
    .await?;
    if !invites::mark_used(&mut tx, invite.id, user.id, now).await? {
        return Err(invite_invalid());
    }
    let token = session::start(&mut tx, &state.config, user.id).await?;
    tx.commit().await?;
    // Their search index and feed are built by the background job (queued with the account).
    state.derive.wake();
    tracing::info!(username = %user.username, "player joined by invite");
    signed_in(&state, &token, &user)
}
