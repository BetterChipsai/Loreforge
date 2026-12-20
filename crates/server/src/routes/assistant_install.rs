//! The Assistant's model server, installed with the module manager (Admin → Modules, ADR-155,
//! ADR-158): the install's state, what an install needs, and starting an install or uninstall.
//! DM only, never under view-as, in every build. Without a module manager every route answers
//! 503 `unavailable`.
//!
//! The Assistant's switch (`routes/assistant.rs`) and its cloud model (`routes/assistant_cloud.rs`)
//! sit beside these. The follower that settles the row when the manager's job ends is
//! [`crate::module_manager`].

use axum::extract::State;
use loreforge_domain::accounts::NotPermitted;
use loreforge_domain::admin::{AdminGrant, authorize_admin};
use loreforge_domain::module_install::{
    ModuleInstallState, ModuleInstallerView, ModulePreflightView, project_module_install,
};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::chat::ollama;
use crate::http::csrf::SameOriginFetch;
use crate::http::view_as::CurrentViewer;
use crate::http::{ApiError, ApiJson, Reply};
use crate::module_manager::{
    self, Failure, INSTALLING, Managed, ModelDownload, UNINSTALLING, any_waiting, installer, observe, started,
};
use crate::repo::modules;
use crate::services::accounts::begin_dm_write;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(get_assistant_installer))
        .routes(api_routes!(get_assistant_install_check))
        .routes(api_routes!(install_assistant))
        .routes(api_routes!(uninstall_assistant))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UninstallAssistantRequest {
    /// Also delete the downloaded models, the Assistant's language model included, unless
    /// Sourcebooks still uses them.
    pub delete_models: bool,
}

fn forbidden(_: NotPermitted) -> ApiError {
    ApiError::forbidden()
}

/// The model an install downloads (ADR-161): the DM's pick, or the host's `ASSISTANT_MODEL`, and
/// its size from the model list while the module manager's model server doesn't list it yet.
async fn model_download(state: &AppState) -> Result<(String, Option<u64>), ApiError> {
    let model = crate::chat::module::load_inputs(state).await?.tuning_now().model;
    let size = loreforge_domain::local_models::by_tag(&model).map(|entry| entry.download_bytes);
    let there = ollama::list_models(&state.chat.managed_url())
        .await
        .is_some_and(|names| names.iter().any(|name| ollama::same_model(name, &model)));
    Ok((model, size.filter(|_| !there)))
}

/// The grant, for the viewer the request is projected for: under view-as that is the player, who
/// gets none. So view-as is refused here on its own, not only by `RequireDm`.
fn grant(current: &CurrentViewer) -> Result<AdminGrant, ApiError> {
    authorize_admin(&current.viewer).map_err(forbidden)
}

/// What the module manager shows of the Assistant's model server, with its row settled if its job
/// has ended (DM only). `reachable` is false while the manager doesn't answer.
#[utoipa::path(
    get, path = "/admin/modules/assistant/installer", tag = "assistant", operation_id = "getAssistantInstaller",
    security(("session" = [])),
    responses(
        (status = 200, description = "The install, its job and the shared model server.", body = ModuleInstallerView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the Assistant.", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager.", body = ErrorEnvelope),
    ),
)]
pub async fn get_assistant_installer(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
) -> Result<Reply<ModuleInstallerView>, ApiError> {
    let grant = grant(&current)?;
    let installer = installer(&state)?;
    let view = observe(&state, installer, Managed::Assistant).await?;
    Ok(Reply::ok(project_module_install(&grant, view)))
}

/// What an install of the Assistant's model server needs, and what it would take over as it is: a
/// model server that runs already, with its version, network and GPU (DM only).
#[utoipa::path(
    get, path = "/admin/modules/assistant/install-check", tag = "assistant", operation_id = "getAssistantInstallCheck",
    security(("session" = [])),
    responses(
        (status = 200, description = "Docker, the GPU, the space, and what is there already.", body = ModulePreflightView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the Assistant.", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager, or it doesn't answer.", body = ErrorEnvelope),
    ),
)]
pub async fn get_assistant_install_check(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
) -> Result<Reply<ModulePreflightView>, ApiError> {
    let grant = grant(&current)?;
    let installer = installer(&state)?;
    let (_, bytes) = model_download(&state).await?;
    let preflight = installer
        .preflight_for(Managed::Assistant, bytes)
        .await
        .map_err(Failure::into_api)?;
    Ok(Reply::ok(project_module_install(&grant, preflight.into_view())))
}

/// Installs the Assistant's model server with the module manager (DM only): starts the shared
/// model server if it isn't running, and downloads the language model the DM picked (or the host
/// named) unless it is there. Once it is, the models it replaced are deleted (ADR-161). An
/// Assistant that is off stays off during the job, and is on once the install has succeeded (a
/// failed install leaves it off). One that is on, powered by the cloud model, stays on during the
/// job and after it, whatever the result; one that is on without the cloud model is off during the
/// job and after a failed one. The answer comes at once; the progress is in `job`.
#[utoipa::path(
    post, path = "/admin/modules/assistant/install", tag = "assistant", operation_id = "installAssistant",
    security(("session" = [])),
    responses(
        (status = 200, description = "The install has started.", body = ModuleInstallerView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the Assistant.", body = ErrorEnvelope),
        (status = 409, description = "An install or uninstall is running (`busy`).", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager, or it doesn't answer.", body = ErrorEnvelope),
    ),
)]
pub async fn install_assistant(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
) -> Result<Reply<ModuleInstallerView>, ApiError> {
    let grant = grant(&current)?;
    let installer = installer(&state)?;
    // Asked before the write lock: the model server may take two seconds to answer.
    let (model, bytes) = model_download(&state).await?;
    // The row and the job start together: under the write lock, and only once the manager has
    // accepted the job (it answers at once).
    let mut tx = begin_dm_write(&state, &auth).await?;
    if any_waiting(&mut tx).await? {
        return Err(module_manager::busy());
    }
    let on_now = crate::chat::module::decide(
        modules::find_state(&mut *tx, Managed::Assistant.row())
            .await?
            .as_deref(),
        state.config.assistant.is_some(),
    );
    let job = installer
        .install_with(
            Managed::Assistant,
            None,
            Some(ModelDownload { name: &model, bytes }),
        )
        .await
        .map_err(Failure::into_api)?;
    modules::set_state(
        &mut tx,
        Managed::Assistant.row(),
        INSTALLING,
        crate::clock::now_ms(),
    )
    .await?;
    state.chat.set_on_before_job(on_now);
    tx.commit().await?;
    module_manager::follow(&state);
    crate::chat::module::refresh(&state).await;
    tracing::info!(user = %auth.user_id, %model, "the Assistant: install started");
    Ok(Reply::ok(project_module_install(
        &grant,
        started(job, ModuleInstallState::Installing),
    )))
}

/// Uninstalls the Assistant's model server with the module manager (DM only): removes its marker,
/// and the shared model server too unless Sourcebooks still needs it. The downloaded models stay
/// unless asked for. An Assistant that is on with the cloud model on stays on during the job and
/// after it, whatever the result. One that is off stays off, and so does one that the cloud model
/// doesn't power (it ends off, even when the uninstall fails). The answer comes at once; the
/// progress is in `job`.
#[utoipa::path(
    post, path = "/admin/modules/assistant/uninstall", tag = "assistant", operation_id = "uninstallAssistant",
    security(("session" = [])),
    request_body = UninstallAssistantRequest,
    responses(
        (status = 200, description = "The uninstall has started.", body = ModuleInstallerView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the Assistant.", body = ErrorEnvelope),
        (status = 409, description = "An install or uninstall is running (`busy`).", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager, or it doesn't answer.", body = ErrorEnvelope),
    ),
)]
pub async fn uninstall_assistant(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
    ApiJson(request): ApiJson<UninstallAssistantRequest>,
) -> Result<Reply<ModuleInstallerView>, ApiError> {
    let grant = grant(&current)?;
    let installer = installer(&state)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    if any_waiting(&mut tx).await? {
        return Err(module_manager::busy());
    }
    let on_now = crate::chat::module::decide(
        modules::find_state(&mut *tx, Managed::Assistant.row())
            .await?
            .as_deref(),
        state.config.assistant.is_some(),
    );
    let job = installer
        .uninstall(Managed::Assistant, false, request.delete_models)
        .await
        .map_err(Failure::into_api)?;
    modules::set_state(
        &mut tx,
        Managed::Assistant.row(),
        UNINSTALLING,
        crate::clock::now_ms(),
    )
    .await?;
    state.chat.set_on_before_job(on_now);
    tx.commit().await?;
    module_manager::follow(&state);
    crate::chat::module::refresh(&state).await;
    tracing::info!(user = %auth.user_id, delete_models = request.delete_models, "the Assistant: uninstall started");
    Ok(Reply::ok(project_module_install(
        &grant,
        started(job, ModuleInstallState::Uninstalling),
    )))
}
