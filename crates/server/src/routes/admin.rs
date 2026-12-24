//! Instance administration (SPEC §10 admin → settings, backup/export; ADR-128..130): DM only.

use crate::chat::ActiveSource;
use axum::extract::State;
use loreforge_domain::admin::{InstanceView, authorize_admin, project_instance};
use loreforge_domain::assistant::AssistantProvider;
use loreforge_domain::views::ErrorEnvelope;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::backup;
use crate::export;
use crate::http::csrf::SameOriginFetch;
use crate::http::{ApiError, Download, Reply};
use crate::repo;
use crate::update::Busy;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(instance))
        .routes(api_routes!(download_backup))
        .routes(api_routes!(download_export))
}

fn forbidden(_: loreforge_domain::accounts::NotPermitted) -> ApiError {
    ApiError::forbidden()
}

/// The permit a backup or export holds while it is made: each holds a full copy of the campaign
/// on disk meanwhile, so they run one at a time. An update's install holds the same permit while
/// it runs (it makes a backup of its own, and restarts the server), and is named when it does.
fn download_permit(state: &AppState) -> Result<tokio::sync::OwnedSemaphorePermit, ApiError> {
    state
        .updates
        .take_download_permit(&state.admin_downloads)
        .map_err(|busy| match busy {
            Busy::Installing => crate::routes::updates::update_in_progress(),
            Busy::Downloading => ApiError::conflict(
                "download_in_progress",
                "A backup or export is already being prepared. Try again when it has finished.",
            ),
        })
}

/// Facts about the running instance: its settings, disk use and size (DM only).
#[utoipa::path(
    get, path = "/admin/instance", tag = "admin", operation_id = "getInstance",
    security(("session" = [])),
    responses(
        (status = 200, description = "The instance's settings, disk use and counts.", body = InstanceView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs administer the instance.", body = ErrorEnvelope),
    ),
)]
pub async fn instance(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<InstanceView>, ApiError> {
    let grant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    let counts = repo::admin::counts(&state.db.reader).await?;
    let data_dir = state.config.data_dir.clone();
    let storage = tokio::task::spawn_blocking(move || backup::storage(&data_dir))
        .await
        .map_err(ApiError::internal)?;
    let config = &state.config;
    let mb = |bytes: u64| bytes / (1024 * 1024);
    let info = InstanceView {
        version: crate::version::current().to_owned(),
        public_url: config.public_origin.clone(),
        tls: config.uses_tls(),
        data_dir: config.data_dir.display().to_string(),
        max_upload_mb: mb(config.max_upload_bytes),
        max_map_upload_mb: mb(config.max_map_upload_bytes),
        session_ttl_days: config.session_ttl.as_secs() / 86_400,
        trusted_proxies: config.trusted_proxies.len(),
        update_check: config.update_check,
        assistant_provider: match state.chat.active().answering_source() {
            ActiveSource::LocalEnv | ActiveSource::LocalRemote | ActiveSource::LocalManaged => {
                AssistantProvider::Local
            }
            ActiveSource::Cloud => AssistantProvider::Cloud,
            ActiveSource::None => AssistantProvider::None,
        },
        storage,
        counts,
    };
    Ok(Reply::ok(project_instance(&grant, info)))
}

/// A backup of the whole instance: a tar archive with a snapshot of the database and every
/// stored file, restorable with `loreforge restore` (DM only).
#[utoipa::path(
    get, path = "/admin/backup", tag = "admin", operation_id = "downloadBackup",
    security(("session" = [])),
    responses(
        (status = 200, description = "The backup archive.", content_type = "application/x-tar", body = Vec<u8>),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs administer the instance.", body = ErrorEnvelope),
        (status = 409, description = "Another backup or export is being prepared (`download_in_progress`), or an update is being installed (`update_in_progress`).", body = ErrorEnvelope),
    ),
)]
pub async fn download_backup(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
) -> Result<Download, ApiError> {
    let grant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    let permit = download_permit(&state)?;
    let data_dir = &state.config.data_dir;
    let file = tempfile::tempfile_in(data_dir).map_err(ApiError::internal)?;
    let (file, manifest) = backup::create(&state.db, data_dir, file)
        .await
        .map_err(ApiError::internal)?;
    tracing::info!(user = %auth.user_id, "a DM downloaded a backup");
    Download::new(&grant, file, "application/x-tar", backup::file_name(&manifest))
        .await
        .map(|download| download.holding(permit))
        .map_err(ApiError::internal)
}

/// The whole campaign as one JSON document: every content table as stored, without credentials,
/// sessions or derived data (DM only).
#[utoipa::path(
    get, path = "/admin/export", tag = "admin", operation_id = "downloadExport",
    security(("session" = [])),
    responses(
        (status = 200, description = "The export document.", content_type = "application/json", body = Object),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs administer the instance.", body = ErrorEnvelope),
        (status = 409, description = "Another backup or export is being prepared (`download_in_progress`), or an update is being installed (`update_in_progress`).", body = ErrorEnvelope),
    ),
)]
pub async fn download_export(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
) -> Result<Download, ApiError> {
    let grant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    let permit = download_permit(&state)?;
    let at = crate::clock::now_ms();
    let file = tempfile::tempfile_in(&state.config.data_dir).map_err(ApiError::internal)?;
    let mut out = tokio::io::BufWriter::new(tokio::fs::File::from_std(file));
    // One read transaction: every table from the same moment.
    let mut tx = state.db.reader.begin().await?;
    export::write(&mut tx, &mut out)
        .await
        .map_err(ApiError::internal)?;
    tx.rollback().await?;
    let file = out.into_inner().into_std().await;
    tracing::info!(user = %auth.user_id, "a DM downloaded the export");
    Download::new(&grant, file, "application/json", export::file_name(at))
        .await
        .map(|download| download.holding(permit))
        .map_err(ApiError::internal)
}
