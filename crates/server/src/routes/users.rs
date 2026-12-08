//! DM account management (SPEC §3): rename, deactivate/reactivate, promote/demote, reset links.
//! The role check (`RequireDm`) runs before any lookup, so players get the same 403 for any id.

use axum::extract::State;
use loreforge_domain::accounts::{
    DisplayName, ResetLinkView, Role, UserAdminView, UserRecord, Username, project_reset_link,
    project_user_for_dm, project_users_for_dm,
};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use sqlx::SqliteConnection;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::auth::tokens::Token;
use crate::clock::{DAY_MS, datetime, now_ms};
use crate::http::{ApiError, ApiJson, ApiPath, Reply};
use crate::repo::{api_tokens, chat, invites, recovery_keys, resets, sessions, users};
use crate::services::accounts::{begin_dm_write, load_user, username_taken};
use crate::services::derive;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(list_users))
        .routes(api_routes!(update_user))
        .routes(api_routes!(deactivate_user))
        .routes(api_routes!(reactivate_user))
        .routes(api_routes!(promote_user))
        .routes(api_routes!(demote_user))
        .routes(api_routes!(create_password_reset_link))
}

/// Reset links expire after a day (ADR-031).
const RESET_TTL_MS: i64 = DAY_MS;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateUserRequest {
    pub username: Option<String>,
    pub display_name: Option<String>,
}

fn last_dm() -> ApiError {
    ApiError::conflict(
        "last_dm",
        "This is the only active DM. Promote another account to DM first.",
    )
}

async fn find_user(conn: &mut SqliteConnection, id: Uuid) -> Result<UserRecord, ApiError> {
    load_user(&mut *conn, id).await?.ok_or_else(ApiError::not_found)
}

/// Refuses to remove the last active DM's DM powers.
async fn guard_last_dm(conn: &mut SqliteConnection, user: &UserRecord) -> Result<(), ApiError> {
    if user.role == Role::Dm && user.active && users::count_active_dms(&mut *conn).await? <= 1 {
        return Err(last_dm());
    }
    Ok(())
}

/// Voids the reset links and invites an account created as a DM, once it loses DM rights: a link
/// it kept must not let it take over an account or bring in a player afterwards.
async fn revoke_issued_links(conn: &mut SqliteConnection, creator: Uuid, now: i64) -> Result<(), ApiError> {
    resets::invalidate_created_by(&mut *conn, creator, now).await?;
    invites::revoke_created_by(&mut *conn, creator, now).await?;
    Ok(())
}

fn admin_reply(auth: &crate::auth::AuthSession, user: &UserRecord) -> Result<Reply<UserAdminView>, ApiError> {
    project_user_for_dm(&auth.viewer(), user)
        .map(Reply::ok)
        .map_err(|_| ApiError::forbidden())
}

/// All accounts, for DM account management.
#[utoipa::path(
    get, path = "/users", tag = "users", operation_id = "listUsers",
    security(("session" = [])),
    responses(
        (status = 200, description = "Every account.", body = Vec<UserAdminView>),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs manage accounts.", body = ErrorEnvelope),
    ),
)]
pub async fn list_users(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<Vec<UserAdminView>>, ApiError> {
    let rows = users::list(&state.db.reader).await?;
    let records: Vec<UserRecord> = rows.into_iter().filter_map(users::UserRow::into_record).collect();
    project_users_for_dm(&auth.viewer(), &records)
        .map(Reply::ok)
        .map_err(|_| ApiError::forbidden())
}

/// Renames an account (username and/or display name).
#[utoipa::path(
    patch, path = "/users/{id}", tag = "users", operation_id = "updateUser",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Account id")),
    request_body = UpdateUserRequest,
    responses(
        (status = 200, description = "The updated account.", body = UserAdminView),
        (status = 403, description = "Only DMs manage accounts.", body = ErrorEnvelope),
        (status = 404, description = "No such account.", body = ErrorEnvelope),
        (status = 409, description = "The username is taken.", body = ErrorEnvelope),
        (status = 422, description = "A field is invalid.", body = ErrorEnvelope),
    ),
)]
pub async fn update_user(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdateUserRequest>,
) -> Result<Reply<UserAdminView>, ApiError> {
    let username = request.username.as_deref().map(Username::parse).transpose()?;
    let display_name = request
        .display_name
        .as_deref()
        .map(DisplayName::parse)
        .transpose()?;

    let mut tx = begin_dm_write(&state, &auth).await?;
    let user = find_user(&mut tx, id).await?;
    let new_username = username.map_or_else(|| user.username.clone(), Username::into_string);
    if new_username != user.username && users::username_taken(&mut *tx, &new_username).await? {
        return Err(username_taken());
    }
    let new_display_name = display_name.map_or_else(|| user.display_name.clone(), DisplayName::into_string);
    users::update_names(&mut tx, id, &new_username, &new_display_name, now_ms()).await?;
    let user = find_user(&mut tx, id).await?;
    tx.commit().await?;
    admin_reply(&auth, &user)
}

/// Deactivates an account and ends all its sessions immediately.
#[utoipa::path(
    post, path = "/users/{id}/deactivate", tag = "users", operation_id = "deactivateUser",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Account id")),
    responses(
        (status = 200, description = "The deactivated account.", body = UserAdminView),
        (status = 403, description = "Only DMs manage accounts.", body = ErrorEnvelope),
        (status = 404, description = "No such account.", body = ErrorEnvelope),
        (status = 409, description = "The last active DM cannot be deactivated.", body = ErrorEnvelope),
    ),
)]
pub async fn deactivate_user(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<UserAdminView>, ApiError> {
    let now = now_ms();
    let mut tx = begin_dm_write(&state, &auth).await?;
    let user = find_user(&mut tx, id).await?;
    guard_last_dm(&mut tx, &user).await?;
    users::set_active(&mut tx, id, false, now).await?;
    sessions::delete_for_user(&mut tx, id).await?;
    api_tokens::delete_for_user(&mut tx, id).await?;
    // Nothing issued before the deactivation may work after a reactivation: the account's own
    // reset links, and any links or invites it created as a DM.
    resets::invalidate_for_user(&mut tx, id, now).await?;
    revoke_issued_links(&mut tx, id, now).await?;
    // Nothing derived for them may outlive their access (ADR-019).
    derive::forget_player(&mut tx, id).await?;
    let user = find_user(&mut tx, id).await?;
    tx.commit().await?;
    state.chat.in_flight().cancel_owner(id);
    // A DM answering as this player stops reading as them.
    state.chat.in_flight().cancel_viewing(id);
    admin_reply(&auth, &user)
}

/// Reactivates an account. The person signs in again with their password.
#[utoipa::path(
    post, path = "/users/{id}/reactivate", tag = "users", operation_id = "reactivateUser",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Account id")),
    responses(
        (status = 200, description = "The reactivated account.", body = UserAdminView),
        (status = 403, description = "Only DMs manage accounts.", body = ErrorEnvelope),
        (status = 404, description = "No such account.", body = ErrorEnvelope),
    ),
)]
pub async fn reactivate_user(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<UserAdminView>, ApiError> {
    let mut tx = begin_dm_write(&state, &auth).await?;
    let before = find_user(&mut tx, id).await?;
    users::set_active(&mut tx, id, true, now_ms()).await?;
    if !before.active && before.role == Role::Player {
        // Their search and feed are built again by the background job.
        derive::player_added(&mut tx, state.clock.now_ms()).await?;
    }
    let user = find_user(&mut tx, id).await?;
    tx.commit().await?;
    state.derive.wake();
    admin_reply(&auth, &user)
}

/// Makes an account a DM (co-DM).
#[utoipa::path(
    post, path = "/users/{id}/promote", tag = "users", operation_id = "promoteUser",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Account id")),
    responses(
        (status = 200, description = "The promoted account.", body = UserAdminView),
        (status = 403, description = "Only DMs manage accounts.", body = ErrorEnvelope),
        (status = 404, description = "No such account.", body = ErrorEnvelope),
    ),
)]
pub async fn promote_user(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<UserAdminView>, ApiError> {
    let mut tx = begin_dm_write(&state, &auth).await?;
    let user = find_user(&mut tx, id).await?;
    if user.role != Role::Dm {
        // Roles are read fresh on every request, so existing sessions simply gain DM rights.
        users::set_role(&mut tx, id, Role::Dm, now_ms()).await?;
        // As a DM they read the DM rows; their player rows go.
        derive::forget_player(&mut tx, id).await?;
    }
    let user = find_user(&mut tx, id).await?;
    tx.commit().await?;
    // An answer started as a player reads as that player no more, and nobody reads as them now.
    state.chat.in_flight().cancel_owner(id);
    state.chat.in_flight().cancel_viewing(id);
    admin_reply(&auth, &user)
}

/// Makes a DM a player again and ends their sessions.
#[utoipa::path(
    post, path = "/users/{id}/demote", tag = "users", operation_id = "demoteUser",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Account id")),
    responses(
        (status = 200, description = "The demoted account.", body = UserAdminView),
        (status = 403, description = "Only DMs manage accounts.", body = ErrorEnvelope),
        (status = 404, description = "No such account.", body = ErrorEnvelope),
        (status = 409, description = "The last active DM cannot be demoted.", body = ErrorEnvelope),
    ),
)]
pub async fn demote_user(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<UserAdminView>, ApiError> {
    let mut tx = begin_dm_write(&state, &auth).await?;
    let user = find_user(&mut tx, id).await?;
    #[cfg(feature = "rag")]
    let mut gone_chats: Vec<Uuid> = Vec::new();
    if user.role == Role::Dm {
        let now = now_ms();
        guard_last_dm(&mut tx, &user).await?;
        users::set_role(&mut tx, id, Role::Player, now).await?;
        // Sign the account out everywhere so no client keeps showing DM-only data it cached.
        sessions::delete_for_user(&mut tx, id).await?;
        // A token minted as a DM must not outlive the DM rights.
        api_tokens::delete_for_user(&mut tx, id).await?;
        // Recovery keys are for DMs only (ADR-157); made a DM again, they make a new one.
        recovery_keys::delete_for_user(&mut tx, id).await?;
        // Their chats may hold DM-only text, and what the assistant said as other players (ADR-149).
        #[cfg(feature = "rag")]
        {
            gone_chats = chat::own_view_conversation_ids(&mut tx, id).await?;
        }
        chat::delete_for_user(&mut tx, id).await?;
        revoke_issued_links(&mut tx, id, now).await?;
        // Anything left from an earlier time as a player goes now; the job builds their rows anew.
        derive::forget_player(&mut tx, id).await?;
        if user.active {
            derive::player_added(&mut tx, state.clock.now_ms()).await?;
        }
    }
    let user = find_user(&mut tx, id).await?;
    tx.commit().await?;
    // A turn of theirs still running read as a DM: it ends without another word (ADR-149).
    state.chat.in_flight().cancel_owner(id);
    // Their Sourcebooks sessions go with their chats (best effort, ADR-154).
    #[cfg(feature = "rag")]
    crate::agent::forget_conversations(&state, id, &gone_chats);
    state.derive.wake();
    admin_reply(&auth, &user)
}

/// Creates a one-time password-reset link (valid for 24 hours) that the DM hands to the person.
/// Earlier unused links for the account stop working.
#[utoipa::path(
    post, path = "/users/{id}/password-reset", tag = "users", operation_id = "createPasswordResetLink",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Account id")),
    responses(
        (status = 201, description = "The one-time link.", body = ResetLinkView),
        (status = 403, description = "Only DMs manage accounts.", body = ErrorEnvelope),
        (status = 404, description = "No such account.", body = ErrorEnvelope),
        (status = 409, description = "The account is deactivated.", body = ErrorEnvelope),
    ),
)]
pub async fn create_password_reset_link(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<ResetLinkView>, ApiError> {
    let now = now_ms();
    let mut tx = begin_dm_write(&state, &auth).await?;
    let user = find_user(&mut tx, id).await?;
    if !user.active {
        return Err(ApiError::conflict(
            "user_inactive",
            "Reactivate the account before creating a reset link.",
        ));
    }
    resets::invalidate_for_user(&mut tx, id, now).await?;
    let token = Token::generate();
    let expires_at = now + RESET_TTL_MS;
    resets::insert(&mut tx, &token.hash(), id, Some(auth.user_id), now, expires_at).await?;
    tx.commit().await?;
    let link = ResetLinkView {
        url: format!(
            "{}/reset-password#token={}",
            state.config.public_origin,
            token.raw()
        ),
        expires_at: datetime(expires_at),
    };
    project_reset_link(&auth.viewer(), link)
        .map(Reply::created)
        .map_err(|_| ApiError::forbidden())
}
