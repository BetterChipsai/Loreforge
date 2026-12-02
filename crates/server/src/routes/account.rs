//! The signed-in user's own account: display name and password (SPEC §3).

use axum::extract::State;
use loreforge_domain::accounts::{DisplayName, MeView, project_me, validate_password};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::AuthSession;
use crate::auth::limits::ClientIp;
use crate::clock::now_ms;
use crate::http::{ApiError, ApiJson, NoContent, Reply};
use crate::repo::{api_tokens, resets, sessions, users};
use crate::services::accounts::{begin_account_write, load_user};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(update_account))
        .routes(api_routes!(change_password))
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
