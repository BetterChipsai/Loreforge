//! Sign-in, first-run setup, sessions and password-reset links (SPEC §3, §11).

use axum::extract::State;
use axum::http::{HeaderName, header};
use loreforge_domain::accounts::{
    DisplayName, MeView, ResetInfoView, Role, Username, project_me, project_reset_info, validate_password,
};
use loreforge_domain::views::{ErrorEnvelope, SetupStatusView};
use loreforge_domain::visibility::Projected;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::AuthSession;
use crate::auth::limits::ClientIp;
use crate::auth::session;
use crate::auth::tokens::parse_token;
use crate::clock::now_ms;
use crate::http::{ApiError, ApiJson, NoContent, Reply};
use crate::repo::{api_tokens, resets, sessions, users};
use crate::services::accounts::{NewAccount, insert_account, load_user, signed_in};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(get_setup_status))
        .routes(api_routes!(complete_setup))
        .routes(api_routes!(login))
        .routes(api_routes!(logout))
        .routes(api_routes!(logout_everywhere))
        .routes(api_routes!(get_me))
        .routes(api_routes!(inspect_password_reset))
        .routes(api_routes!(complete_password_reset))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetupRequest {
    /// The token from the setup link printed in the server log.
    pub token: String,
    pub username: String,
    pub display_name: String,
    pub password: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResetTokenRequest {
    pub token: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResetPasswordRequest {
    pub token: String,
    pub password: String,
}

fn reset_invalid() -> ApiError {
    ApiError::bad_request(
        "reset_invalid",
        "This reset link is no longer valid. Ask your DM for a new one.",
    )
}

/// Whether the instance still needs its first DM account.
#[utoipa::path(
    get, path = "/auth/setup-status", tag = "auth", operation_id = "getSetupStatus",
    responses((status = 200, description = "Setup state.", body = SetupStatusView)),
)]
pub async fn get_setup_status(State(state): State<AppState>) -> Result<Reply<SetupStatusView>, ApiError> {
    let needs_setup = users::count(&state.db.reader).await? == 0;
    Ok(Reply::ok(Projected::non_content(SetupStatusView { needs_setup })))
}

/// Creates the first DM account with the one-time setup token and signs them in.
#[utoipa::path(
    post, path = "/auth/setup", tag = "auth", operation_id = "completeSetup",
    request_body = SetupRequest,
    responses(
        (status = 200, description = "The first DM account; the session cookie is set.", body = MeView),
        (status = 400, description = "The setup token is not valid.", body = ErrorEnvelope),
        (status = 409, description = "An account already exists.", body = ErrorEnvelope),
        (status = 422, description = "A field is invalid.", body = ErrorEnvelope),
        (status = 429, description = "Too many attempts.", body = ErrorEnvelope),
    ),
)]
pub async fn complete_setup(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(request): ApiJson<SetupRequest>,
) -> Result<Reply<MeView>, ApiError> {
    state.limits.check_ip(ip)?;
    let token_ok = parse_token(&request.token).is_some_and(|hash| state.setup.matches(&hash));
    if !token_ok {
        return Err(ApiError::bad_request(
            "invalid_setup_token",
            "This setup link is not valid. Use the link printed in the server log.",
        ));
    }
    let username = Username::parse(&request.username)?;
    let display_name = DisplayName::parse(&request.display_name)?;
    validate_password(&request.password)?;
    let password_hash = state.passwords.hash(request.password).await?;

    let mut tx = state.db.write().await?;
    if users::count(&mut *tx).await? > 0 {
        return Err(ApiError::conflict(
            "already_set_up",
            "This instance already has an account. Sign in instead.",
        ));
    }
    let user = insert_account(
        &mut tx,
        &NewAccount {
            username,
            display_name,
            role: Role::Dm,
            password_hash,
        },
    )
    .await?;
    let token = session::start(&mut tx, &state.config, user.id).await?;
    tx.commit().await?;
    state.setup.disarm();
    tracing::info!(username = %user.username, "first DM account created");
    signed_in(&state, &token, &user)
}

/// Signs in with username and password.
#[utoipa::path(
    post, path = "/auth/login", tag = "auth", operation_id = "login",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Signed in; the session cookie is set.", body = MeView),
        (status = 401, description = "The username and password don't match.", body = ErrorEnvelope),
        (status = 429, description = "Too many attempts.", body = ErrorEnvelope),
    ),
)]
pub async fn login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(request): ApiJson<LoginRequest>,
) -> Result<Reply<MeView>, ApiError> {
    state.limits.check_ip(ip)?;
    // A name that can't exist can't sign in, and must not become a rate-limiter key.
    let Ok(username) = Username::parse(&request.username) else {
        return Err(ApiError::invalid_credentials());
    };
    state.limits.check_account(username.as_str(), ip)?;

    let account = users::find_login(&state.db.reader, username.as_str()).await?;
    // Deactivated accounts fail exactly like wrong passwords.
    let stored = account
        .as_ref()
        .filter(|account| account.active)
        .and_then(|account| account.password_hash.clone());
    let verified = state.passwords.verify(request.password, stored).await?;
    let (true, Some(account)) = (verified, account) else {
        return Err(ApiError::invalid_credentials());
    };

    let mut tx = state.db.write().await?;
    let user = load_user(&mut *tx, account.id)
        .await?
        .filter(|user| user.active)
        .ok_or_else(ApiError::invalid_credentials)?;
    // A change or reset may have replaced the password while it was being checked; only the
    // credential still stored under the write lock may start a session.
    if users::password_hash(&mut *tx, account.id).await? != account.password_hash {
        return Err(ApiError::invalid_credentials());
    }
    let token = session::start(&mut tx, &state.config, user.id).await?;
    tx.commit().await?;
    signed_in(&state, &token, &user)
}

fn signed_out() -> NoContent {
    NoContent::new().with_header(
        HeaderName::from_static("clear-site-data"),
        session::clear_site_data(),
    )
}

/// Ends the current session.
#[utoipa::path(
    post, path = "/auth/logout", tag = "auth", operation_id = "logout",
    responses((status = 204, description = "Signed out; the session cookie is cleared.")),
)]
pub async fn logout(State(state): State<AppState>, auth: Option<AuthSession>) -> Result<NoContent, ApiError> {
    if let Some(auth) = auth {
        let mut tx = state.db.write().await?;
        sessions::delete(&mut tx, &auth.token_hash).await?;
        tx.commit().await?;
    }
    Ok(signed_out().with_header(header::SET_COOKIE, session::clear_cookie(&state.config)))
}

/// Ends every session of the signed-in account, on all devices.
#[utoipa::path(
    post, path = "/auth/logout-everywhere", tag = "auth", operation_id = "logoutEverywhere",
    security(("session" = [])),
    responses(
        (status = 204, description = "All sessions ended; the session cookie is cleared."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
    ),
)]
pub async fn logout_everywhere(
    State(state): State<AppState>,
    auth: AuthSession,
) -> Result<NoContent, ApiError> {
    let mut tx = state.db.write().await?;
    sessions::delete_for_user(&mut tx, auth.user_id).await?;
    api_tokens::delete_for_user(&mut tx, auth.user_id).await?;
    tx.commit().await?;
    Ok(signed_out().with_header(header::SET_COOKIE, session::clear_cookie(&state.config)))
}

/// The signed-in account.
#[utoipa::path(
    get, path = "/auth/me", tag = "auth", operation_id = "getMe",
    security(("session" = [])),
    responses(
        (status = 200, description = "The signed-in account.", body = MeView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
    ),
)]
pub async fn get_me(State(state): State<AppState>, auth: AuthSession) -> Result<Reply<MeView>, ApiError> {
    let user = load_user(&state.db.reader, auth.user_id)
        .await?
        .ok_or_else(ApiError::unauthenticated)?;
    let me = project_me(&auth.viewer(), &user).map_err(|_| ApiError::unauthenticated())?;
    Ok(Reply::ok(me))
}

/// Tells the holder of a reset link which account it is for.
#[utoipa::path(
    post, path = "/auth/password-reset/inspect", tag = "auth", operation_id = "inspectPasswordReset",
    request_body = ResetTokenRequest,
    responses(
        (status = 200, description = "The link is valid.", body = ResetInfoView),
        (status = 400, description = "The link is not valid (unknown, used or expired).", body = ErrorEnvelope),
        (status = 429, description = "Too many attempts.", body = ErrorEnvelope),
    ),
)]
pub async fn inspect_password_reset(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(request): ApiJson<ResetTokenRequest>,
) -> Result<Reply<ResetInfoView>, ApiError> {
    state.limits.check_ip(ip)?;
    let hash = parse_token(&request.token).ok_or_else(reset_invalid)?;
    let reset = resets::find_open(&state.db.reader, &hash, now_ms())
        .await?
        .ok_or_else(reset_invalid)?;
    Ok(Reply::ok(project_reset_info(reset.username)))
}

/// Sets a new password with a one-time reset link, ends all other sessions and signs in.
#[utoipa::path(
    post, path = "/auth/password-reset", tag = "auth", operation_id = "completePasswordReset",
    request_body = ResetPasswordRequest,
    responses(
        (status = 200, description = "Password changed and signed in.", body = MeView),
        (status = 400, description = "The link is not valid.", body = ErrorEnvelope),
        (status = 422, description = "The password is invalid.", body = ErrorEnvelope),
        (status = 429, description = "Too many attempts.", body = ErrorEnvelope),
    ),
)]
pub async fn complete_password_reset(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    ApiJson(request): ApiJson<ResetPasswordRequest>,
) -> Result<Reply<MeView>, ApiError> {
    state.limits.check_ip(ip)?;
    let hash = parse_token(&request.token).ok_or_else(reset_invalid)?;
    validate_password(&request.password)?;
    let password_hash = state.passwords.hash(request.password).await?;

    let now = now_ms();
    let mut tx = state.db.write().await?;
    let reset = resets::find_open(&mut *tx, &hash, now)
        .await?
        .ok_or_else(reset_invalid)?;
    if !resets::mark_used(&mut tx, &hash, now).await? {
        return Err(reset_invalid());
    }
    users::set_password(&mut tx, reset.user_id, &password_hash, now).await?;
    sessions::delete_for_user(&mut tx, reset.user_id).await?;
    api_tokens::delete_for_user(&mut tx, reset.user_id).await?;
    let user = load_user(&mut *tx, reset.user_id)
        .await?
        .ok_or_else(reset_invalid)?;
    let token = session::start(&mut tx, &state.config, user.id).await?;
    tx.commit().await?;
    signed_in(&state, &token, &user)
}
