//! Updates (ADR-139): what DMs see of updates, and their check of GitHub for a newer release.
//! DM only: a DM viewing as a player is that player here and gets 403, and the check is a change
//! (it asks GitHub and remembers the answer), so it needs the same-origin `Origin` like any POST
//! and is refused under view-as.

use axum::extract::State;
use axum::http::StatusCode;
use loreforge_domain::admin::{UpdateStatusView, authorize_admin, project_updates};
use loreforge_domain::views::ErrorEnvelope;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::http::{ApiError, Reply};
use crate::update::CheckFailed;
use crate::update::github::CheckError;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(update_status))
        .routes(api_routes!(check_for_updates))
}

fn forbidden(_: loreforge_domain::accounts::NotPermitted) -> ApiError {
    ApiError::forbidden()
}

fn check_failed(err: CheckFailed) -> ApiError {
    match err {
        CheckFailed::Off => ApiError::conflict(
            "update_checks_off",
            "Update checks are turned off on this server (UPDATE_CHECK=off).",
        ),
        CheckFailed::Check(CheckError::Unavailable(reason)) => ApiError::unavailable(reason),
        CheckFailed::Check(CheckError::RateLimited { retry_after_secs }) => {
            ApiError::rate_limited(retry_after_secs)
        }
        CheckFailed::Check(err @ CheckError::Unverified { .. }) => {
            tracing::warn!(error = %err, "a newer release didn't verify");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "update_unverified",
                "A newer release was found, but its signature could not be verified, so it is not offered.",
            )
        }
    }
}

/// The running version, whether this server can install updates, the last check of GitHub and the
/// newer release it found, and how the last update ended (DM only). Never contacts GitHub.
#[utoipa::path(
    get, path = "/admin/updates", tag = "admin", operation_id = "getUpdateStatus",
    security(("session" = [])),
    responses(
        (status = 200, description = "What is known about updates.", body = UpdateStatusView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs administer the instance.", body = ErrorEnvelope),
    ),
)]
pub async fn update_status(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<UpdateStatusView>, ApiError> {
    let grant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    let view = state.updates.status_view().await.map_err(ApiError::internal)?;
    Ok(Reply::ok(project_updates(&grant, view)))
}

/// Asks GitHub for the latest release and, when it is newer, reads and verifies its signed
/// manifest; then answers what is known about updates, as `getUpdateStatus` does (DM only). GitHub
/// is asked at most once a minute: a check sooner answers what the last one found. GitHub sees the
/// server's address and a `User-Agent` of `Loreforge-updater`, nothing else (ADR-139).
#[utoipa::path(
    post, path = "/admin/updates/check", tag = "admin", operation_id = "checkForUpdates",
    security(("session" = [])),
    responses(
        (status = 200, description = "Checked; what is known about updates now.", body = UpdateStatusView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs administer the instance.", body = ErrorEnvelope),
        (status = 409, description = "Update checks are turned off (`UPDATE_CHECK=off`).", body = ErrorEnvelope),
        (status = 429, description = "GitHub refused: too many requests from this server's address. `Retry-After` says when to try again.", body = ErrorEnvelope),
        (status = 502, description = "A newer release was found, but its signed manifest is missing or doesn't verify, so it is not offered.", body = ErrorEnvelope),
        (status = 503, description = "GitHub couldn't be reached, or answered with an error.", body = ErrorEnvelope),
    ),
)]
pub async fn check_for_updates(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<UpdateStatusView>, ApiError> {
    let grant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    state.updates.check().await.map_err(check_failed)?;
    tracing::info!(user = %auth.user_id, "a DM checked for updates");
    let view = state.updates.status_view().await.map_err(ApiError::internal)?;
    Ok(Reply::ok(project_updates(&grant, view)))
}
