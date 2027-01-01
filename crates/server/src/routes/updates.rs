//! Updates (ADR-139, ADR-141): what DMs see of updates, their check of GitHub for a newer release,
//! and the install of one. DM only: a DM viewing as a player is that player here and gets 403, and
//! the check and the install are changes (the check asks GitHub and remembers the answer), so they
//! need the same-origin `Origin` like any POST and are refused under view-as.

use axum::extract::State;
use axum::http::StatusCode;
use loreforge_domain::admin::{UpdateStatusView, authorize_admin, project_updates};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::http::{ApiError, ApiJson, Reply};
use crate::update::CheckFailed;
use crate::update::apply::{self, InstallError};
use crate::update::github::CheckError;
use crate::update::layout::ReleaseVersion;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(update_status))
        .routes(api_routes!(check_for_updates))
        .routes(api_routes!(install_update))
}

fn forbidden(_: loreforge_domain::accounts::NotPermitted) -> ApiError {
    ApiError::forbidden()
}

fn checks_off() -> ApiError {
    ApiError::conflict(
        "update_checks_off",
        "Update checks are turned off on this server (UPDATE_CHECK=off).",
    )
}

fn check_error(err: CheckError) -> ApiError {
    match err {
        CheckError::Unavailable(reason) => ApiError::unavailable(reason),
        CheckError::RateLimited { retry_after_secs } => ApiError::rate_limited(retry_after_secs),
        err @ CheckError::Unverified { .. } => {
            tracing::warn!(error = %err, "a newer release didn't verify");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "update_unverified",
                "A newer release was found, but its signature could not be verified, so it is not offered.",
            )
        }
    }
}

fn check_failed(err: CheckFailed) -> ApiError {
    match err {
        CheckFailed::Off => checks_off(),
        CheckFailed::Check(err) => check_error(err),
    }
}

/// Another install runs: it holds the permit backups and exports take too, so they answer this as
/// well while it runs.
pub(crate) fn update_in_progress() -> ApiError {
    ApiError::conflict(
        "update_in_progress",
        "An update is being installed. Try again when it has finished.",
    )
}

fn install_failed(err: InstallError) -> ApiError {
    match err {
        InstallError::ChecksOff => checks_off(),
        InstallError::NotSupported(_) | InstallError::NoAsset => ApiError::conflict(
            "update_not_supported",
            "This server can't install updates in the app. Update the image instead.",
        ),
        InstallError::InProgress => update_in_progress(),
        InstallError::DownloadInProgress => ApiError::conflict(
            "download_in_progress",
            "A backup or export is being prepared. Try again when it has finished.",
        ),
        InstallError::Recording => ApiError::conflict(
            "recording_in_progress",
            "A recording is running. Try again when it has ended.",
        ),
        InstallError::Stale(_) => ApiError::conflict(
            "update_stale",
            "This version is no longer the latest release. Check for updates again.",
        ),
        InstallError::RestartNeeded => ApiError::conflict(
            "update_restart_needed",
            "The server isn't running the update it installed last. Restart it, then try again.",
        ),
        InstallError::NeedsImage(_) => ApiError::conflict(
            "update_needs_image",
            "This release can't be installed in the app: it needs a new image.",
        ),
        InstallError::NoSpace { .. } => ApiError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "update_no_space",
            "There isn't enough free disk space for the update.",
        ),
        InstallError::Check(err) => check_error(err),
        InstallError::Io(err) => ApiError::internal(err),
    }
}

/// The release to install.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallUpdateRequest {
    /// The newer release a check found (`available.version`), like `1.2.3`.
    pub version: String,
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

/// Starts installing a newer release (DM only). Before it answers, GitHub is asked as a check asks
/// (or a check less than a minute old answers) and the release's signed manifest is verified in
/// the server, never taken from what it remembers: it must still be the latest release,
/// installable here, with enough free disk space. Then the install runs in the background (`job`
/// in the answer, `getUpdateStatus` while it runs): download, check against the signature, a test
/// of the new version on a copy of the database, a backup, and a restart into the new version,
/// which the server rolls back by itself if it doesn't start (ADR-141). The wiki is offline for
/// about a minute during the restart.
#[utoipa::path(
    post, path = "/admin/updates/install", tag = "admin", operation_id = "installUpdate",
    security(("session" = [])),
    request_body = InstallUpdateRequest,
    responses(
        (status = 202, description = "The install runs; what is known about updates now.", body = UpdateStatusView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs administer the instance.", body = ErrorEnvelope),
        (status = 409, description = "Update checks are off (`update_checks_off`), this server can't install updates in the app (`update_not_supported`), an install, backup or export runs (`update_in_progress`, `download_in_progress`), the Discord recorder is recording (`recording_in_progress`), the server isn't running the update it installed last and needs a restart first (`update_restart_needed`), the version is no longer the latest release (`update_stale`), or the release needs a new image (`update_needs_image`).", body = ErrorEnvelope),
        (status = 422, description = "The body has no valid release version like 1.2.3 (`invalid_body`, with `field` `version` when the version is there but isn't one).", body = ErrorEnvelope),
        (status = 429, description = "GitHub refused: too many requests from this server's address. `Retry-After` says when to try again.", body = ErrorEnvelope),
        (status = 502, description = "The release's signed manifest is missing or doesn't verify.", body = ErrorEnvelope),
        (status = 503, description = "GitHub couldn't be reached, or answered with an error.", body = ErrorEnvelope),
        (status = 507, description = "There isn't enough free disk space in the data directory for the install.", body = ErrorEnvelope),
    ),
)]
pub async fn install_update(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<InstallUpdateRequest>,
) -> Result<Reply<UpdateStatusView>, ApiError> {
    let grant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    let Some(version) = ReleaseVersion::parse(&request.version) else {
        return Err(ApiError::invalid_field(
            "invalid_body",
            "The version is not a release version like 1.2.3.",
            "version",
        ));
    };
    // On a task of its own: a client that goes away doesn't cut the install's start short.
    let started = {
        let (state, version) = (state.clone(), version.clone());
        tokio::spawn(async move { apply::install(&state, &version).await })
            .await
            .map_err(ApiError::internal)?
    };
    if let Err(err) = started {
        tracing::info!(%version, error = %err, "the update was not started");
        return Err(install_failed(err));
    }
    tracing::info!(user = %auth.user_id, %version, "a DM started installing an update");
    let view = state.updates.status_view().await.map_err(ApiError::internal)?;
    Ok(Reply::accepted(project_updates(&grant, view)))
}
