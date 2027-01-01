//! The modules that come with the releases (Admin → Modules, ADR-163): one set of routes for all of
//! them, by their key. What the module manager shows of one, the check before an install or
//! update, and starting an install, update or uninstall. DM only, never under view-as.
//!
//! The Assistant's model server and Sourcebooks are such modules: their switches
//! (`routes/assistant.rs`, `rag/routes.rs`) sit beside these. The keys are the ones this Loreforge
//! has pages for ([`crate::module_manager::listed`]); any other is 404. Without a module manager
//! every route but the list answers 503 `unavailable`.

use axum::extract::State;
use loreforge_domain::accounts::NotPermitted;
use loreforge_domain::admin::{AdminGrant, authorize_admin};
use loreforge_domain::module_install::{
    ListedModulesView, ModuleCheckView, ModuleInstallState, ModuleInstallerView, project_module_install,
};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::{AuthSession, RequireDm};
use crate::http::csrf::SameOriginFetch;
use crate::http::path::ApiPath;
use crate::http::view_as::CurrentViewer;
use crate::http::{ApiError, ApiJson, Reply};
use crate::module_manager::listed::{self, Listed, start_failed};
use crate::module_manager::{
    self, Failure, INSTALLING, Installer, Job, UNINSTALLING, any_waiting, installer, started,
};
use crate::repo::modules;
use crate::services::accounts::begin_dm_write;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(list_modules))
        .routes(api_routes!(get_module_installer))
        .routes(api_routes!(check_module))
        .routes(api_routes!(install_module))
        .routes(api_routes!(update_module))
        .routes(api_routes!(uninstall_module))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UninstallModuleRequest {
    /// Also delete what the DM put into the module and what it made from that.
    pub delete_library: bool,
    /// Also delete the module's downloaded models. The language models stay while another module
    /// uses the model server.
    pub delete_models: bool,
}

fn forbidden(_: NotPermitted) -> ApiError {
    ApiError::forbidden()
}

/// The grant, for the viewer the request is projected for: under view-as that is the player, who
/// gets none. So view-as is refused here on its own, not only by `RequireDm`.
fn grant(current: &CurrentViewer) -> Result<AdminGrant, ApiError> {
    authorize_admin(&current.viewer).map_err(forbidden)
}

/// The modules that come with the releases and that this Loreforge has pages for (DM only). Never
/// asks the module manager.
#[utoipa::path(
    get, path = "/admin/modules", tag = "modules", operation_id = "listModules",
    security(("session" = [])),
    responses(
        (status = 200, description = "Their keys.", body = ListedModulesView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up modules.", body = ErrorEnvelope),
    ),
)]
pub async fn list_modules(
    State(state): State<AppState>,
    _: RequireDm,
    current: CurrentViewer,
) -> Result<Reply<ListedModulesView>, ApiError> {
    let grant = grant(&current)?;
    let modules = listed::known(&state)
        .into_iter()
        .map(|listed| listed.key().to_owned())
        .collect();
    Ok(Reply::ok(project_module_install(
        &grant,
        ListedModulesView { modules },
    )))
}

/// What the module manager shows of the module, with its row settled if its job has ended (DM
/// only). `reachable` is false while the manager doesn't answer.
#[utoipa::path(
    get, path = "/admin/modules/{key}/installer", tag = "modules", operation_id = "getModuleInstaller",
    security(("session" = [])),
    params(("key" = String, Path, description = "The module's key.")),
    responses(
        (status = 200, description = "The install, its job and its versions.", body = ModuleInstallerView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up modules.", body = ErrorEnvelope),
        (status = 404, description = "There is no such module.", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager.", body = ErrorEnvelope),
    ),
)]
pub async fn get_module_installer(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
    ApiPath(key): ApiPath<String>,
) -> Result<Reply<ModuleInstallerView>, ApiError> {
    let grant = grant(&current)?;
    let module = listed::find(&state, &key)?;
    let view = listed::observe(&state, installer(&state)?, module).await?;
    Ok(Reply::ok(project_module_install(&grant, view)))
}

/// The check before an install or update (DM only): the version it brings and what it needs, or why
/// it can't be (`problem`). It first sees to it that the module manager has the module list of the
/// running version. When Loreforge came as an image, that means downloading the version's signed
/// release file from GitHub, once; with `UPDATE_CHECK=off` it never does (`checksOff`).
#[utoipa::path(
    post, path = "/admin/modules/{key}/install-check", tag = "modules", operation_id = "checkModule",
    security(("session" = [])),
    params(("key" = String, Path, description = "The module's key.")),
    responses(
        (status = 200, description = "Whether it can be installed or updated, and what that takes.", body = ModuleCheckView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up modules.", body = ErrorEnvelope),
        (status = 404, description = "There is no such module.", body = ErrorEnvelope),
        (status = 429, description = "GitHub refused: too many requests from this server's address. `Retry-After` says when to try again.", body = ErrorEnvelope),
        (status = 502, description = "The version's module list doesn't verify or can't be used (`module_list_invalid`).", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager, or it doesn't answer (`unavailable`), or GitHub couldn't be asked for the version's module list (`module_list_unavailable`).", body = ErrorEnvelope),
    ),
)]
pub async fn check_module(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
    ApiPath(key): ApiPath<String>,
) -> Result<Reply<ModuleCheckView>, ApiError> {
    let grant = grant(&current)?;
    let module = listed::find(&state, &key)?;
    let view = listed::check(&state, installer(&state)?, module).await?;
    tracing::info!(user = %auth.user_id, module = module.key(), "a DM checked a module");
    Ok(Reply::ok(project_module_install(&grant, view)))
}

/// Starts a job of the module manager: under the write lock, and its row changes only once the
/// manager has accepted the job, which it does at once.
async fn start(
    state: &AppState,
    auth: &AuthSession,
    module: Listed,
    row: &'static str,
    job: impl AsyncFnOnce(&Installer) -> Result<Job, Failure>,
) -> Result<Job, ApiError> {
    let installer = installer(state)?;
    let mut tx = begin_dm_write(state, auth).await?;
    if any_waiting(state, &mut tx).await? {
        return Err(module_manager::busy());
    }
    let before = modules::find_state(&mut *tx, module.key()).await?;
    let job = job(installer).await.map_err(start_failed)?;
    modules::set_state(&mut tx, module.key(), row, crate::clock::now_ms()).await?;
    // Before the commit: whoever sees the new row may ask at once how it was before.
    let on = before.as_deref() == Some("installed");
    installer.note_before_job(module, on || !module.has_switch());
    if module == Listed::ASSISTANT {
        let on = crate::chat::module::decide(before.as_deref(), state.config.assistant.is_some());
        state.chat.set_on_before_job(on);
    }
    tx.commit().await?;
    module_manager::follow(state);
    if module == Listed::ASSISTANT {
        crate::chat::module::refresh(state).await;
    }
    Ok(job)
}

/// Installs the module with the module manager (DM only): the version its list names, with a token
/// of its own. An installed one is started anew. The module is off until the install has
/// succeeded; then it is on. The Assistant and Sourcebooks bring the shared model server along, and
/// the language model the DM picked unless it is there (ADR-161); once it is, the models it
/// replaced are deleted. An Assistant that is on, powered by the cloud model, stays on during the
/// job and after it, whatever the result. The answer comes at once; the progress is in `job`.
#[utoipa::path(
    post, path = "/admin/modules/{key}/install", tag = "modules", operation_id = "installModule",
    security(("session" = [])),
    params(("key" = String, Path, description = "The module's key.")),
    responses(
        (status = 200, description = "The install has started.", body = ModuleInstallerView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up modules.", body = ErrorEnvelope),
        (status = 404, description = "There is no such module.", body = ErrorEnvelope),
        (status = 409, description = "A module is being installed, updated or removed (`busy`), or this one can't be installed now (`module_not_available`).", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager, or it doesn't answer.", body = ErrorEnvelope),
    ),
)]
pub async fn install_module(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
    ApiPath(key): ApiPath<String>,
) -> Result<Reply<ModuleInstallerView>, ApiError> {
    let grant = grant(&current)?;
    let module = listed::find(&state, &key)?;
    installer(&state)?;
    let supplies = module.supplies(&state).await?;
    let job = start(&state, &auth, module, INSTALLING, async |installer| {
        installer.install(module, &supplies).await
    })
    .await?;
    tracing::info!(user = %auth.user_id, module = module.key(), "a module's install started");
    Ok(Reply::ok(project_module_install(
        &grant,
        started(job, ModuleInstallState::Installing),
    )))
}

/// Updates the module to the version the manager's list names (DM only). It is off meanwhile. If
/// the new version doesn't start properly, the manager brings the one before back. One that is
/// switched off stays off. The answer comes at once; the progress is in `job`.
#[utoipa::path(
    post, path = "/admin/modules/{key}/update", tag = "modules", operation_id = "updateModule",
    security(("session" = [])),
    params(("key" = String, Path, description = "The module's key.")),
    responses(
        (status = 200, description = "The update has started.", body = ModuleInstallerView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up modules.", body = ErrorEnvelope),
        (status = 404, description = "There is no such module.", body = ErrorEnvelope),
        (status = 409, description = "A module is being installed, updated or removed (`busy`), or there is nothing to update (`module_not_available`).", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager, or it doesn't answer.", body = ErrorEnvelope),
    ),
)]
pub async fn update_module(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
    ApiPath(key): ApiPath<String>,
) -> Result<Reply<ModuleInstallerView>, ApiError> {
    let grant = grant(&current)?;
    let module = listed::find(&state, &key)?;
    installer(&state)?;
    let supplies = module.supplies(&state).await?;
    let job = start(&state, &auth, module, INSTALLING, async |installer| {
        installer.update(module, &supplies).await
    })
    .await?;
    tracing::info!(user = %auth.user_id, module = module.key(), "a module's update started");
    Ok(Reply::ok(project_module_install(
        &grant,
        started(job, ModuleInstallState::Updating),
    )))
}

/// Uninstalls the module with the module manager (DM only). What the DM put into it and its
/// downloaded models stay unless asked for, and the shared model server stays while another module
/// needs it. An Assistant that is on with the cloud model stays on. The answer comes at once; the
/// progress is in `job`.
#[utoipa::path(
    post, path = "/admin/modules/{key}/uninstall", tag = "modules", operation_id = "uninstallModule",
    security(("session" = [])),
    params(("key" = String, Path, description = "The module's key.")),
    request_body = UninstallModuleRequest,
    responses(
        (status = 200, description = "The uninstall has started.", body = ModuleInstallerView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up modules.", body = ErrorEnvelope),
        (status = 404, description = "There is no such module.", body = ErrorEnvelope),
        (status = 409, description = "A module is being installed, updated or removed (`busy`), or this one isn't there (`module_not_available`).", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager, or it doesn't answer.", body = ErrorEnvelope),
    ),
)]
pub async fn uninstall_module(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
    ApiPath(key): ApiPath<String>,
    ApiJson(request): ApiJson<UninstallModuleRequest>,
) -> Result<Reply<ModuleInstallerView>, ApiError> {
    let grant = grant(&current)?;
    let module = listed::find(&state, &key)?;
    let job = start(&state, &auth, module, UNINSTALLING, async |installer| {
        installer
            .uninstall(module, request.delete_library, request.delete_models)
            .await
    })
    .await?;
    tracing::info!(
        user = %auth.user_id,
        module = module.key(),
        delete_library = request.delete_library,
        delete_models = request.delete_models,
        "a module's uninstall started"
    );
    Ok(Reply::ok(project_module_install(
        &grant,
        started(job, ModuleInstallState::Uninstalling),
    )))
}
