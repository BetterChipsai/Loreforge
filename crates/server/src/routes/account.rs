//! The signed-in user's own account: display name, password, and a DM's recovery key (SPEC §3,
//! ADR-157).

use axum::extract::State;
use loreforge_domain::accounts::{
    DisplayName, MeView, RecoveryKeyStatusView, RecoveryKeyView, project_me, project_recovery_key,
    project_recovery_key_status, validate_password,
};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::limits::ClientIp;
use crate::auth::recovery::RecoveryKey;
use crate::auth::{AuthSession, RequireDm};
use crate::clock::{datetime, now_ms};
use crate::http::{ApiError, ApiJson, NoContent, Reply};
use crate::repo::{api_tokens, recovery_keys, resets, sessions, users};
use crate::services::accounts::{begin_account_write, begin_dm_write, load_user};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(update_account))
        .routes(api_routes!(change_password))
        .routes(api_routes!(get_recovery_key_status, create_recovery_key))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateAccountRequest {
    pub display_name: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateRecoveryKeyRequest {
    pub current_password: String,
}

/// Changes the signed-in user's display name.
#[utoipa::path(
    patch, path = "/account", tag = "account", operation_id = "updateAccount",
    security(("session" = [])),
    request_body = UpdateAccountRequest,
    responses(
        (status = 200, description = "The updated account.", body = MeView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 422, description = "The display name is invalid.", body = ErrorEnvelope),
    ),
)]
pub async fn update_account(
    State(state): State<AppState>,
    auth: AuthSession,
    ApiJson(request): ApiJson<UpdateAccountRequest>,
) -> Result<Reply<MeView>, ApiError> {
    let display_name = DisplayName::parse(&request.display_name)?;
    let mut tx = begin_account_write(&state, &auth).await?;
    users::set_display_name(&mut tx, auth.user_id, display_name.as_str(), now_ms()).await?;
    let user = load_user(&mut *tx, auth.user_id)
        .await?
        .ok_or_else(ApiError::unauthenticated)?;
    tx.commit().await?;
    let me = project_me(&auth.viewer(), &user).map_err(|_| ApiError::unauthenticated())?;
    Ok(Reply::ok(me))
}

/// Changes the signed-in user's password and signs out their other sessions.
#[utoipa::path(
    post, path = "/account/password", tag = "account", operation_id = "changePassword",
    security(("session" = [])),
    request_body = ChangePasswordRequest,
    responses(
        (status = 204, description = "Password changed; other sessions ended."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 422, description = "The current password is wrong or the new one is invalid.", body = ErrorEnvelope),
        (status = 429, description = "Too many attempts.", body = ErrorEnvelope),
    ),
)]
pub async fn change_password(
    State(state): State<AppState>,
    auth: AuthSession,
    ClientIp(ip): ClientIp,
    ApiJson(request): ApiJson<ChangePasswordRequest>,
) -> Result<NoContent, ApiError> {
    // Guessing the current password here is as sensitive as guessing it at login.
    state.limits.check_account(&auth.username, ip)?;
    validate_password(&request.new_password).map_err(|_| {
        ApiError::invalid_field(
            "invalid_password",
            "Passwords are 10–256 characters.",
            "newPassword",
        )
    })?;
    let stored = users::password_hash(&state.db.reader, auth.user_id).await?;
    if !state.passwords.verify(request.current_password, stored).await? {
        return Err(ApiError::invalid_field(
            "wrong_password",
            "The current password is not correct.",
            "currentPassword",
        ));
    }
    let password_hash = state.passwords.hash(request.new_password).await?;
    let now = now_ms();
    // If the session ended while the hashes ran (e.g. a reset link was used), this change loses.
    let mut tx = begin_account_write(&state, &auth).await?;
    users::set_password(&mut tx, auth.user_id, &password_hash, now).await?;
    sessions::delete_for_user_except(&mut tx, auth.user_id, &auth.token_hash).await?;
    api_tokens::delete_for_user(&mut tx, auth.user_id).await?;
    resets::invalidate_for_user(&mut tx, auth.user_id, now).await?;
    tx.commit().await?;
    Ok(NoContent::new())
}

/// Whether the signed-in DM has a recovery key, and since when (ADR-157).
#[utoipa::path(
    get, path = "/account/recovery-key", tag = "account", operation_id = "getRecoveryKeyStatus",
    security(("session" = [])),
    responses(
        (status = 200, description = "The key's age, or none.", body = RecoveryKeyStatusView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs have recovery keys.", body = ErrorEnvelope),
    ),
)]
pub async fn get_recovery_key_status(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<RecoveryKeyStatusView>, ApiError> {
    let created_at = recovery_keys::created_at(&state.db.reader, auth.user_id).await?;
    project_recovery_key_status(&auth.viewer(), auth.user_id, created_at.map(datetime))
        .map(Reply::ok)
        .map_err(|_| ApiError::forbidden())
}

/// Makes a new recovery key for the signed-in DM, after checking their password (ADR-157). The
/// old key stops working. The answer is the only time the key is shown.
#[utoipa::path(
    post, path = "/account/recovery-key", tag = "account", operation_id = "createRecoveryKey",
    security(("session" = [])),
    request_body = CreateRecoveryKeyRequest,
    responses(
        (status = 201, description = "The new key, shown once.", body = RecoveryKeyView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs have recovery keys.", body = ErrorEnvelope),
        (status = 422, description = "The current password is wrong.", body = ErrorEnvelope),
        (status = 429, description = "Too many attempts.", body = ErrorEnvelope),
    ),
)]
pub async fn create_recovery_key(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ClientIp(ip): ClientIp,
    ApiJson(request): ApiJson<CreateRecoveryKeyRequest>,
) -> Result<Reply<RecoveryKeyView>, ApiError> {
    // A key replaces a forgotten password, so making one needs the password, rate-limited as at
    // login: a session someone left open must not be enough.
    state.limits.check_account(&auth.username, ip)?;
    let stored = users::password_hash(&state.db.reader, auth.user_id).await?;
    if !state.passwords.verify(request.current_password, stored).await? {
        return Err(ApiError::invalid_field(
            "wrong_password",
            "The current password is not correct.",
            "currentPassword",
        ));
    }
    let key = RecoveryKey::generate();
    let now = now_ms();
    // Re-checks under the write lock that the session is live and still a DM's.
    let mut tx = begin_dm_write(&state, &auth).await?;
    recovery_keys::replace(&mut tx, auth.user_id, &key.hash(), now).await?;
    tx.commit().await?;
    let view = RecoveryKeyView {
        recovery_key: key.display().to_owned(),
        created_at: datetime(now),
    };
    project_recovery_key(&auth.viewer(), auth.user_id, view)
        .map(|view| Reply::created(view).no_store())
        .map_err(|_| ApiError::forbidden())
}
