//! Sourcebooks routes (feature `rag`), under `/api/v1/rag`: DM only. Every handler checks the
//! session (a DM's own, never view-as: `RequireDm`, and the grant built from the viewer the
//! request is projected for) before anything else, validates its input against the service's
//! contract, and only then calls the service. Path parameters are all `{id}`; pages and names
//! travel as query parameters.

use axum::extract::rejection::QueryRejection;
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::{StatusCode, header};
use loreforge_domain::accounts::NotPermitted;
use loreforge_domain::rag::{
    RagEntityView, RagGrant, RagInstallState, RagInstallerView, RagJobView, RagLookupView, RagModuleView,
    RagPreflightView, RagStatusView, RagTurnView, authorize_rag, project_rag,
};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::{IntoParams, OpenApi, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use super::client::{invalid_query, invalid_upload};
use super::installer::{self, Installer, Managed};
use super::reply::{RagFile, RagFileKind};
use super::{ids, input, module};
use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::http::csrf::SameOriginFetch;
use crate::http::view_as::CurrentViewer;
use crate::http::{ApiError, ApiJson, ApiPath, NoContent, Reply};
use crate::repo::modules;
use crate::services::accounts::begin_dm_write;

#[derive(OpenApi)]
#[openapi(tags((name = "rag", description = "Sourcebooks: the DM's rulebook library, with lookups, chat, Foundry exports and book uploads.")))]
struct RagDoc;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(RagDoc::openapi())
        // A book streams through to the service; the handler checks its length itself.
        .routes(api_routes!(upload_rag_book))
        .layer(DefaultBodyLimit::disable())
        .routes(api_routes!(get_rag_module, set_rag_module))
        .routes(api_routes!(get_rag_install_check))
        .routes(api_routes!(install_rag_module))
        .routes(api_routes!(uninstall_rag_module))
        .routes(api_routes!(get_assistant_installer))
        .routes(api_routes!(get_assistant_install_check))
        .routes(api_routes!(install_assistant))
        .routes(api_routes!(uninstall_assistant))
        .routes(api_routes!(get_rag_status))
        .routes(api_routes!(lookup_rag))
        .routes(api_routes!(get_rag_entity))
        .routes(api_routes!(get_rag_entity_source))
        .routes(api_routes!(download_rag_foundry_entity))
        .routes(api_routes!(get_rag_book_page))
        .routes(api_routes!(download_rag_foundry_library))
        .routes(api_routes!(send_rag_message))
        .routes(api_routes!(delete_rag_conversation))
        .routes(api_routes!(check_rag_upload))
        .routes(api_routes!(list_rag_jobs))
        .routes(api_routes!(get_rag_job))
}

fn forbidden(_: NotPermitted) -> ApiError {
    ApiError::forbidden()
}

/// The grant, for the viewer the request is projected for: under view-as that is the player, who
/// gets none. So view-as is refused here on its own, not only by `RequireDm`.
fn grant(current: &CurrentViewer) -> Result<RagGrant, ApiError> {
    authorize_rag(&current.viewer).map_err(forbidden)
}

/// The grant for a route of the module itself: as [`grant`], then 404 while Sourcebooks is
/// switched off (ADR-147), as in a build without it. Players and view-as get their 401 or 403
/// first, so the answer never tells them whether the module is on.
async fn open(state: &AppState, current: &CurrentViewer) -> Result<RagGrant, ApiError> {
    let grant = grant(current)?;
    if !module::enabled(&state.db.reader, &state.rag).await? {
        return Err(ApiError::not_found());
    }
    Ok(grant)
}

/// The highest page number accepted: far beyond any book.
const MAX_PAGE: u32 = 100_000;

fn page(page: Option<u32>) -> Result<Option<u32>, ApiError> {
    match page {
        Some(page) if !(1..=MAX_PAGE).contains(&page) => Err(invalid_query()),
        page => Ok(page),
    }
}

fn entity_id(id: String) -> Result<String, ApiError> {
    input::entity(&id)?;
    Ok(id)
}

// ---- the switch and the install (Admin → Modules) -----------------------------------------------

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetRagModuleRequest {
    pub enabled: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UninstallRagModuleRequest {
    /// Also delete the books and their index. A host folder (`RAG_PDF_DIR`) is never deleted.
    pub delete_library: bool,
    /// Also delete the downloaded models, the language model included, unless another module
    /// still uses them.
    pub delete_models: bool,
}

fn module_view(state: &AppState, enabled: bool, installer: Option<RagInstallerView>) -> RagModuleView {
    RagModuleView {
        enabled,
        configured: state.rag.is_manual(),
        installer,
    }
}

/// The module manager, or 503 when this server has none.
fn installer(state: &AppState) -> Result<&Installer, ApiError> {
    state.rag.installer().ok_or_else(installer::manager_unavailable)
}

/// What the manager shows, with the row settled if its job has ended; `reachable: false` when it
/// doesn't answer. A job still running gets a follower, should none run (after a restart).
async fn observe(
    state: &AppState,
    installer: &Installer,
    managed: Managed,
) -> Result<RagInstallerView, ApiError> {
    let status = match installer.status(managed).await {
        Ok(status) => status,
        Err(err) => {
            tracing::warn!(error = %err, "the module manager is unavailable");
            return Ok(RagInstallerView::unreachable());
        }
    };
    if installer::settle(state, managed, &status).await? {
        installer::follow(state);
    }
    Ok(status.into_view().unwrap_or_else(|err| {
        tracing::warn!(error = %err, "the module manager's status isn't understood");
        RagInstallerView::unreachable()
    }))
}

/// The module as it is now, for the DM holding `grant`.
async fn module_reply(state: &AppState, grant: &RagGrant) -> Result<Reply<RagModuleView>, ApiError> {
    let installer = match state.rag.installer() {
        Some(installer) => Some(observe(state, installer, Managed::Sourcebooks).await?),
        None => None,
    };
    let enabled = module::enabled(&state.db.reader, &state.rag).await?;
    Ok(Reply::ok(project_rag(
        grant,
        module_view(state, enabled, installer),
    )))
}

/// Whether Sourcebooks is on and, where this server has the module manager, what it shows of the
/// install (DM only).
#[utoipa::path(
    get, path = "/admin/modules/sourcebooks", tag = "rag", operation_id = "getRagModule",
    security(("session" = [])),
    responses(
        (status = 200, description = "Whether the module is on, how its service is set up, and the install.", body = RagModuleView),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
    ),
)]
pub async fn get_rag_module(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
) -> Result<Reply<RagModuleView>, ApiError> {
    let grant = grant(&current)?;
    module_reply(&state, &grant).await
}

/// Switches Sourcebooks on or off (DM only). Off, its routes answer 404 and the library stays
/// where it is; on again, everything is as before. It can be switched on when `RAG_URL` and
/// `RAG_TOKEN` are set by hand, or once the module manager has installed it.
#[utoipa::path(
    put, path = "/admin/modules/sourcebooks", tag = "rag", operation_id = "setRagModule",
    security(("session" = [])),
    request_body = SetRagModuleRequest,
    responses(
        (status = 200, description = "The module as it is now.", body = RagModuleView),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 409, description = "It is being installed or removed (`busy`).", body = ErrorEnvelope),
        (status = 503, description = "Switching on while it isn't set up or installed, or while the module manager doesn't answer.", body = ErrorEnvelope),
    ),
)]
pub async fn set_rag_module(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
    ApiJson(request): ApiJson<SetRagModuleRequest>,
) -> Result<Reply<RagModuleView>, ApiError> {
    let grant = grant(&current)?;
    if request.enabled && !state.rag.is_manual() {
        match state.rag.installer() {
            None => {
                return Err(ApiError::unavailable(
                    "Sourcebooks can't be switched on: RAG_URL and RAG_TOKEN aren't set",
                ));
            }
            Some(installer) => {
                let status = installer
                    .status(Managed::Sourcebooks)
                    .await
                    .map_err(installer::Failure::into_api)?;
                if !status.runs() {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "unavailable",
                        "Install Sourcebooks before switching it on.",
                    ));
                }
            }
        }
    }
    let mut tx = begin_dm_write(&state, &auth).await?;
    if module::waiting(modules::find_state(&mut *tx, module::KEY).await?.as_deref()) {
        return Err(installer::busy());
    }
    module::set_enabled(&mut tx, request.enabled, crate::clock::now_ms()).await?;
    tx.commit().await?;
    tracing::info!(user = %auth.user_id, enabled = request.enabled, "Sourcebooks switched");
    module_reply(&state, &grant).await
}

/// What an install of Sourcebooks needs, and what it would take over as it is: an install made by
/// hand, its library and models (DM only).
#[utoipa::path(
    get, path = "/admin/modules/sourcebooks/install-check", tag = "rag", operation_id = "getRagInstallCheck",
    security(("session" = [])),
    responses(
        (status = 200, description = "Docker, the GPU, the space, and what is there already.", body = RagPreflightView),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager, or it doesn't answer.", body = ErrorEnvelope),
    ),
)]
pub async fn get_rag_install_check(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
) -> Result<Reply<RagPreflightView>, ApiError> {
    let grant = grant(&current)?;
    let preflight = installer(&state)?
        .preflight(Managed::Sourcebooks)
        .await
        .map_err(installer::Failure::into_api)?;
    Ok(Reply::ok(project_rag(&grant, preflight.into_view())))
}

/// Installs Sourcebooks with the module manager (DM only): builds the service, fetches its models
/// and starts it, taking over what is there already. The module is off until the install has
/// succeeded; then it is on. The answer comes at once; the install's progress is in the module's
/// `installer.job`.
#[utoipa::path(
    post, path = "/admin/modules/sourcebooks/install", tag = "rag", operation_id = "installRagModule",
    security(("session" = [])),
    responses(
        (status = 200, description = "The install has started.", body = RagModuleView),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 409, description = "An install or uninstall is running (`busy`).", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager, or it doesn't answer.", body = ErrorEnvelope),
    ),
)]
pub async fn install_rag_module(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
) -> Result<Reply<RagModuleView>, ApiError> {
    let grant = grant(&current)?;
    let installer = installer(&state)?;
    let token = state
        .rag
        .service_token()
        .ok_or_else(installer::manager_unavailable)?;
    // The row and the job start together: under the write lock, and only once the manager has
    // accepted the job (it answers at once).
    let mut tx = begin_dm_write(&state, &auth).await?;
    if any_waiting(&mut tx).await? {
        return Err(installer::busy());
    }
    let job = installer
        .install(Managed::Sourcebooks, Some(token))
        .await
        .map_err(installer::Failure::into_api)?;
    modules::set_state(&mut tx, module::KEY, module::INSTALLING, crate::clock::now_ms()).await?;
    tx.commit().await?;
    installer::follow(&state);
    tracing::info!(user = %auth.user_id, "Sourcebooks: install started");
    Ok(Reply::ok(project_rag(
        &grant,
        module_view(&state, false, Some(started(job, RagInstallState::Installing))),
    )))
}

/// Uninstalls Sourcebooks with the module manager (DM only): stops and removes its containers,
/// and deletes the library or the models only when asked. The module is off from now on. The
/// answer comes at once; the progress is in the module's `installer.job`.
#[utoipa::path(
    post, path = "/admin/modules/sourcebooks/uninstall", tag = "rag", operation_id = "uninstallRagModule",
    security(("session" = [])),
    request_body = UninstallRagModuleRequest,
    responses(
        (status = 200, description = "The uninstall has started.", body = RagModuleView),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 409, description = "An install or uninstall is running (`busy`).", body = ErrorEnvelope),
        (status = 503, description = "This server has no module manager, or it doesn't answer.", body = ErrorEnvelope),
    ),
)]
pub async fn uninstall_rag_module(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
    ApiJson(request): ApiJson<UninstallRagModuleRequest>,
) -> Result<Reply<RagModuleView>, ApiError> {
    let grant = grant(&current)?;
    let installer = installer(&state)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    if any_waiting(&mut tx).await? {
        return Err(installer::busy());
    }
    let job = installer
        .uninstall(
            Managed::Sourcebooks,
            request.delete_library,
            request.delete_models,
        )
        .await
        .map_err(installer::Failure::into_api)?;
    modules::set_state(&mut tx, module::KEY, module::UNINSTALLING, crate::clock::now_ms()).await?;
    tx.commit().await?;
    installer::follow(&state);
    tracing::info!(
        user = %auth.user_id,
        delete_library = request.delete_library,
        delete_models = request.delete_models,
        "Sourcebooks: uninstall started"
    );
    Ok(Reply::ok(project_rag(
        &grant,
        module_view(&state, false, Some(started(job, RagInstallState::Uninstalling))),
    )))
}

/// Whether the manager is at work on any module: it runs one job at a time.
async fn any_waiting(conn: &mut sqlx::SqliteConnection) -> Result<bool, sqlx::Error> {
    for managed in Managed::ALL {
        if module::waiting(modules::find_state(&mut *conn, managed.row()).await?.as_deref()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The installer as a job has just started.
fn started(job: installer::Job, state: RagInstallState) -> RagInstallerView {
    match job.into_view() {
        Ok(job) => RagInstallerView {
            reachable: true,
            state: Some(state),
            library: None,
            models: None,
            job: Some(job),
            components: Vec::new(),
        },
        Err(err) => {
            tracing::warn!(error = %err, "the module manager's job isn't understood");
            RagInstallerView::unreachable()
        }
    }
}

// ---- the Assistant's model server (Admin → Modules) --------------------------------------------

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UninstallAssistantRequest {
    /// Also delete the downloaded models, the Assistant's language model included, unless
    /// Sourcebooks still uses them.
    pub delete_models: bool,
}

/// What the module manager shows of the Assistant's model server, with its row settled if its job
/// has ended (DM only). `reachable` is false while the manager doesn't answer.
#[utoipa::path(
    get, path = "/admin/modules/assistant/installer", tag = "rag", operation_id = "getAssistantInstaller",
    security(("session" = [])),
    responses(
        (status = 200, description = "The install, its job and the shared model server.", body = RagInstallerView),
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
) -> Result<Reply<RagInstallerView>, ApiError> {
    let grant = grant(&current)?;
    let installer = installer(&state)?;
    let view = observe(&state, installer, Managed::Assistant).await?;
    Ok(Reply::ok(project_rag(&grant, view)))
}

/// What an install of the Assistant's model server needs, and what it would take over as it is: a
/// model server that runs already, with its version, network and GPU (DM only).
#[utoipa::path(
    get, path = "/admin/modules/assistant/install-check", tag = "rag", operation_id = "getAssistantInstallCheck",
    security(("session" = [])),
    responses(
        (status = 200, description = "Docker, the GPU, the space, and what is there already.", body = RagPreflightView),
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
) -> Result<Reply<RagPreflightView>, ApiError> {
    let grant = grant(&current)?;
    let preflight = installer(&state)?
        .preflight(Managed::Assistant)
        .await
        .map_err(installer::Failure::into_api)?;
    Ok(Reply::ok(project_rag(&grant, preflight.into_view())))
}

/// Installs the Assistant's model server with the module manager (DM only): starts the shared
/// model server if it isn't running, and downloads the language model unless it is there. An
/// Assistant that is off stays off during the job, and is on once the install has succeeded (a
/// failed install leaves it off). One that is on, powered by the cloud model, stays on during the
/// job and after it, whatever the result; one that is on without the cloud model is off during the
/// job and after a failed one. The answer comes at once; the progress is in `job`.
#[utoipa::path(
    post, path = "/admin/modules/assistant/install", tag = "rag", operation_id = "installAssistant",
    security(("session" = [])),
    responses(
        (status = 200, description = "The install has started.", body = RagInstallerView),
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
) -> Result<Reply<RagInstallerView>, ApiError> {
    let grant = grant(&current)?;
    let installer = installer(&state)?;
    // The row and the job start together: under the write lock, and only once the manager has
    // accepted the job (it answers at once).
    let mut tx = begin_dm_write(&state, &auth).await?;
    if any_waiting(&mut tx).await? {
        return Err(installer::busy());
    }
    let on_now = crate::chat::module::decide(
        modules::find_state(&mut *tx, Managed::Assistant.row())
            .await?
            .as_deref(),
        state.config.assistant.is_some(),
    );
    let job = installer
        .install(Managed::Assistant, None)
        .await
        .map_err(installer::Failure::into_api)?;
    modules::set_state(
        &mut tx,
        Managed::Assistant.row(),
        module::INSTALLING,
        crate::clock::now_ms(),
    )
    .await?;
    state.chat.set_on_before_job(on_now);
    tx.commit().await?;
    installer::follow(&state);
    crate::chat::module::refresh(&state).await;
    tracing::info!(user = %auth.user_id, "the Assistant: install started");
    Ok(Reply::ok(project_rag(
        &grant,
        started(job, RagInstallState::Installing),
    )))
}

/// Uninstalls the Assistant's model server with the module manager (DM only): removes its marker,
/// and the shared model server too unless Sourcebooks still needs it. The downloaded models stay
/// unless asked for. An Assistant that is on with the cloud model on stays on during the job and
/// after it, whatever the result. One that is off stays off, and so does one that the cloud model
/// doesn't power (it ends off, even when the uninstall fails). The answer comes at once; the
/// progress is in `job`.
#[utoipa::path(
    post, path = "/admin/modules/assistant/uninstall", tag = "rag", operation_id = "uninstallAssistant",
    security(("session" = [])),
    request_body = UninstallAssistantRequest,
    responses(
        (status = 200, description = "The uninstall has started.", body = RagInstallerView),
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
) -> Result<Reply<RagInstallerView>, ApiError> {
    let grant = grant(&current)?;
    let installer = installer(&state)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    if any_waiting(&mut tx).await? {
        return Err(installer::busy());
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
        .map_err(installer::Failure::into_api)?;
    modules::set_state(
        &mut tx,
        Managed::Assistant.row(),
        module::UNINSTALLING,
        crate::clock::now_ms(),
    )
    .await?;
    state.chat.set_on_before_job(on_now);
    tx.commit().await?;
    installer::follow(&state);
    crate::chat::module::refresh(&state).await;
    tracing::info!(user = %auth.user_id, delete_models = request.delete_models, "the Assistant: uninstall started");
    Ok(Reply::ok(project_rag(
        &grant,
        started(job, RagInstallState::Uninstalling),
    )))
}

// ---- status -------------------------------------------------------------------------------------

/// Whether Sourcebooks is set up and its service is up, and what the library holds. Always 200
/// while the module is on: when `RAG_URL` isn't set, `configured` is false and the service isn't
/// asked.
#[utoipa::path(
    get, path = "/rag/status", tag = "rag", operation_id = "getRagStatus",
    security(("session" = [])),
    responses(
        (status = 200, description = "The module's status.", body = RagStatusView),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "Sourcebooks is switched off.", body = ErrorEnvelope),
    ),
)]
pub async fn get_rag_status(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
) -> Result<Reply<RagStatusView>, ApiError> {
    let grant = open(&state, &current).await?;
    Ok(Reply::ok(project_rag(&grant, state.rag.status().await)))
}

// ---- lookup and entities ------------------------------------------------------------------------

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RagLookupQuery {
    /// What to look up: a name, or a name and a field ("ash wyrmling swim speed"); 1–200
    /// characters.
    pub q: String,
    /// Picks the n-th candidate of an earlier disambiguation (1–10).
    pub pick: Option<u8>,
}

/// Looks something up in the library. Never uses the language model.
#[utoipa::path(
    get, path = "/rag/lookup", tag = "rag", operation_id = "lookupRag",
    security(("session" = [])),
    params(RagLookupQuery),
    responses(
        (status = 200, description = "The answer: a statblock, a field, a disambiguation or nothing found.", body = RagLookupView),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 422, description = "`q` is missing, empty or longer than 200 characters, or `pick` is not 1–10.", body = ErrorEnvelope),
        (status = 429, description = "Too many lookups at once.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable.", body = ErrorEnvelope),
    ),
)]
pub async fn lookup_rag(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
    query: Result<Query<RagLookupQuery>, QueryRejection>,
) -> Result<Reply<RagLookupView>, ApiError> {
    let grant = open(&state, &current).await?;
    let Query(query) = query.map_err(|_| invalid_query())?;
    let (q, pick) = input::lookup(&query.q, query.pick)?;
    let view = state.rag.lookup(q, pick).await?;
    Ok(Reply::ok(project_rag(&grant, view)))
}

/// An entity with its verbatim text.
#[utoipa::path(
    get, path = "/rag/entities/{id}", tag = "rag", operation_id = "getRagEntity",
    security(("session" = [])),
    params(("id" = String, Path, description = "Entity id")),
    responses(
        (status = 200, description = "The entity.", body = RagEntityView),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "No such entity. Also while Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 429, description = "Too many lookups at once.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable.", body = ErrorEnvelope),
    ),
)]
pub async fn get_rag_entity(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
    ApiPath(id): ApiPath<String>,
) -> Result<Reply<RagEntityView>, ApiError> {
    let grant = open(&state, &current).await?;
    let id = entity_id(id)?;
    let view = state.rag.entity(&id).await?;
    Ok(Reply::ok(project_rag(&grant, view)))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RagEntityPageQuery {
    /// One of the entity's pages, whole. Without it, the entity's own region of its first page.
    pub page: Option<u32>,
}

/// The picture of an entity as printed: its region of its first page, or one of its pages whole.
#[utoipa::path(
    get, path = "/rag/entities/{id}/source", tag = "rag", operation_id = "getRagEntitySource",
    security(("session" = [])),
    params(("id" = String, Path, description = "Entity id"), RagEntityPageQuery),
    responses(
        (status = 200, description = "The picture.", content_type = "image/png", body = Vec<u8>),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "No such entity, or the page isn't one of its pages. Also while Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 422, description = "`page` is not a page number.", body = ErrorEnvelope),
        (status = 429, description = "Too many pictures at once.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable.", body = ErrorEnvelope),
    ),
)]
pub async fn get_rag_entity_source(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
    ApiPath(id): ApiPath<String>,
    query: Result<Query<RagEntityPageQuery>, QueryRejection>,
) -> Result<RagFile, ApiError> {
    let grant = open(&state, &current).await?;
    let id = entity_id(id)?;
    let Query(query) = query.map_err(|_| invalid_query())?;
    let page = page(query.page)?;
    let (body, permit) = state.rag.entity_source(&id, page).await?;
    let name = match page {
        Some(page) => format!("{id}-p{page}.png"),
        None => format!("{id}.png"),
    };
    RagFile::new(&grant, RagFileKind::Page, &name, body, permit)
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RagBookPageQuery {
    /// The page, from 1.
    pub page: u32,
}

/// A whole page of a book (what an answer's citation points at).
#[utoipa::path(
    get, path = "/rag/books/{id}/source", tag = "rag", operation_id = "getRagBookPage",
    security(("session" = [])),
    params(("id" = String, Path, description = "Book id"), RagBookPageQuery),
    responses(
        (status = 200, description = "The page.", content_type = "image/png", body = Vec<u8>),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "No such book, or the book has no such page. Also while Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 422, description = "`page` is missing or not a page number.", body = ErrorEnvelope),
        (status = 429, description = "Too many pictures at once.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable.", body = ErrorEnvelope),
    ),
)]
pub async fn get_rag_book_page(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
    ApiPath(id): ApiPath<String>,
    query: Result<Query<RagBookPageQuery>, QueryRejection>,
) -> Result<RagFile, ApiError> {
    let grant = open(&state, &current).await?;
    if !ids::is_book_id(&id) {
        return Err(ApiError::not_found());
    }
    let Query(query) = query.map_err(|_| invalid_query())?;
    let page = page(Some(query.page))?.unwrap_or(1);
    let (body, permit) = state.rag.book_page(&id, page).await?;
    RagFile::new(
        &grant,
        RagFileKind::Page,
        &format!("{id}-p{page}.png"),
        body,
        permit,
    )
}

// ---- Foundry VTT --------------------------------------------------------------------------------

/// An entity as a Foundry VTT (dnd5e) document, to import.
#[utoipa::path(
    get, path = "/rag/entities/{id}/foundry", tag = "rag", operation_id = "downloadRagFoundryEntity",
    security(("session" = [])),
    params(("id" = String, Path, description = "Entity id")),
    responses(
        (status = 200, description = "The document, as an attachment.", content_type = "application/json", body = Object),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "No such entity, or its kind has no Foundry form. Also while Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 429, description = "Too many exports at once.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable.", body = ErrorEnvelope),
    ),
)]
pub async fn download_rag_foundry_entity(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
    ApiPath(id): ApiPath<String>,
) -> Result<RagFile, ApiError> {
    let grant = open(&state, &current).await?;
    let id = entity_id(id)?;
    let (body, permit) = state.rag.foundry_entity(&id).await?;
    RagFile::new(
        &grant,
        RagFileKind::FoundryDocument,
        &format!("{id}.foundry.json"),
        body,
        permit,
    )
}

/// The whole library for Foundry VTT: one JSON document per book, zipped. One export at a time.
#[utoipa::path(
    get, path = "/rag/foundry", tag = "rag", operation_id = "downloadRagFoundryLibrary",
    security(("session" = [])),
    responses(
        (status = 200, description = "The archive, as an attachment.", content_type = "application/zip", body = Vec<u8>),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 409, description = "The library is already being exported.", body = ErrorEnvelope),
        (status = 429, description = "The service is too busy.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable.", body = ErrorEnvelope),
    ),
)]
pub async fn download_rag_foundry_library(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
) -> Result<RagFile, ApiError> {
    let grant = open(&state, &current).await?;
    let (body, permit) = state.rag.foundry_library().await?;
    let at = crate::clock::datetime(crate::clock::now_ms());
    let name = format!(
        "foundry-library-{:04}{:02}{:02}.zip",
        at.year(),
        u8::from(at.month()),
        at.day()
    );
    tracing::info!(user = %auth.user_id, "a DM downloaded the Sourcebooks library for Foundry");
    RagFile::new(&grant, RagFileKind::FoundryLibrary, &name, body, permit)
}

// ---- chat ---------------------------------------------------------------------------------------

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RagMessageRequest {
    /// 1–2000 characters.
    pub message: String,
}

/// Asks the library something in a conversation: an answer with citations, suggestions, or a roll
/// on a table. The conversation's id is chosen by the client; its history is kept by the service,
/// per DM, for a while.
#[utoipa::path(
    post, path = "/rag/conversations/{id}/messages", tag = "rag", operation_id = "sendRagMessage",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "The conversation (a UUID the client chooses)")),
    request_body = RagMessageRequest,
    responses(
        (status = 200, description = "The answer.", body = RagTurnView),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "The conversation id is not a UUID. Also while Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 422, description = "The message is empty or longer than 2000 characters.", body = ErrorEnvelope),
        (status = 429, description = "Another answer is being written. Try again when it is done.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable or took too long.", body = ErrorEnvelope),
    ),
)]
pub async fn send_rag_message(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
    ApiPath(conversation): ApiPath<Uuid>,
    ApiJson(request): ApiJson<RagMessageRequest>,
) -> Result<Reply<RagTurnView>, ApiError> {
    let grant = open(&state, &current).await?;
    let message = input::message(&request.message)?;
    let session = ids::session_id(auth.user_id, conversation);
    let turn = state.rag.chat(&session, message).await?;
    Ok(Reply::ok(project_rag(&grant, turn)))
}

/// Forgets a conversation's history. Idempotent.
#[utoipa::path(
    delete, path = "/rag/conversations/{id}", tag = "rag", operation_id = "deleteRagConversation",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "The conversation")),
    responses(
        (status = 204, description = "Forgotten."),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "The conversation id is not a UUID. Also while Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 429, description = "Too many requests at once.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_rag_conversation(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
    ApiPath(conversation): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    open(&state, &current).await?;
    state
        .rag
        .forget(&ids::session_id(auth.user_id, conversation))
        .await?;
    Ok(NoContent::new())
}

// ---- books --------------------------------------------------------------------------------------

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RagUploadCheckRequest {
    /// The book's file name: 1–180 characters ending in `.pdf`, without path separators,
    /// reserved characters or a Windows device name.
    pub name: String,
    /// Its size in bytes.
    pub size: u64,
}

/// The smallest PDF: its `%PDF-` header.
const MIN_PDF: u64 = 5;

/// Whether a book would be taken now: before the browser sends the whole file.
#[utoipa::path(
    post, path = "/rag/books/check", tag = "rag", operation_id = "checkRagUpload",
    security(("session" = [])),
    request_body = RagUploadCheckRequest,
    responses(
        (status = 204, description = "An upload of this book would be taken now."),
        (status = 400, description = "The file name isn't allowed, or the size is too small for a PDF.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 409, description = "A book with this file name is already in the library.", body = ErrorEnvelope),
        (status = 413, description = "The book is larger than this server accepts.", body = ErrorEnvelope),
        (status = 429, description = "The upload queue is full.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable or out of space.", body = ErrorEnvelope),
    ),
)]
pub async fn check_rag_upload(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
    ApiJson(request): ApiJson<RagUploadCheckRequest>,
) -> Result<NoContent, ApiError> {
    open(&state, &current).await?;
    if !ids::is_upload_name(&request.name) || request.size < MIN_PDF {
        return Err(invalid_upload());
    }
    if request.size > state.rag.max_upload_bytes()? {
        return Err(crate::routes::assets::too_large());
    }
    state.rag.check_upload(&request.name, request.size).await?;
    Ok(NoContent::new())
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RagUploadQuery {
    /// The book's file name: 1–180 characters ending in `.pdf`, without path separators,
    /// reserved characters or a Windows device name.
    pub name: String,
}

/// The PDF's bytes.
#[derive(ToSchema)]
#[schema(value_type = String, format = Binary)]
#[allow(dead_code)]
pub struct RagPdf(Vec<u8>);

/// Adds a book to the library: the PDF streams through to the service, which reads it in the
/// background. Send it with its Content-Length.
#[utoipa::path(
    post, path = "/rag/books", tag = "rag", operation_id = "uploadRagBook",
    security(("session" = [])),
    params(RagUploadQuery),
    request_body(content = RagPdf, content_type = "application/pdf"),
    responses(
        (status = 202, description = "The book is stored and queued to be read.", body = RagJobView),
        (status = 400, description = "No valid `name`, no Content-Length, not a PDF, or the upload broke off.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 409, description = "A book with this file name is already in the library.", body = ErrorEnvelope),
        (status = 413, description = "The book is larger than this server accepts, or longer than its Content-Length.", body = ErrorEnvelope),
        (status = 415, description = "The body is not `application/pdf`.", body = ErrorEnvelope),
        (status = 429, description = "Another book is being uploaded, or the upload queue is full.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable or out of space.", body = ErrorEnvelope),
    ),
)]
pub async fn upload_rag_book(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    current: CurrentViewer,
    query: Result<Query<RagUploadQuery>, QueryRejection>,
    request: Request,
) -> Result<Reply<RagJobView>, ApiError> {
    let grant = open(&state, &current).await?;
    // Everything is checked before the body is read.
    let pdf = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|essence| essence.trim().eq_ignore_ascii_case("application/pdf"));
    if !pdf {
        return Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "Send the book as a PDF (Content-Type: application/pdf).",
        ));
    }
    let Ok(Query(query)) = query else {
        return Err(invalid_upload());
    };
    if !ids::is_upload_name(&query.name) {
        return Err(invalid_upload());
    }
    let length = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|&length| length >= MIN_PDF)
        .ok_or_else(invalid_upload)?;
    if length > state.rag.max_upload_bytes()? {
        return Err(crate::routes::assets::too_large());
    }
    let job = state.rag.upload(&query.name, length, request.into_body()).await?;
    tracing::info!(user = %auth.user_id, bytes = length, "a DM added a book to Sourcebooks");
    Ok(Reply::accepted(project_rag(&grant, job)))
}

// ---- jobs ---------------------------------------------------------------------------------------

/// The latest book uploads being read, newest first.
#[utoipa::path(
    get, path = "/rag/jobs", tag = "rag", operation_id = "listRagJobs",
    security(("session" = [])),
    responses(
        (status = 200, description = "The jobs.", body = Vec<RagJobView>),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 429, description = "Too many requests at once.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable.", body = ErrorEnvelope),
    ),
)]
pub async fn list_rag_jobs(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
) -> Result<Reply<Vec<RagJobView>>, ApiError> {
    let grant = open(&state, &current).await?;
    let jobs = state.rag.jobs().await?;
    Ok(Reply::ok(project_rag(&grant, jobs)))
}

/// One upload being read.
#[utoipa::path(
    get, path = "/rag/jobs/{id}", tag = "rag", operation_id = "getRagJob",
    security(("session" = [])),
    params(("id" = String, Path, description = "Job id")),
    responses(
        (status = 200, description = "The job.", body = RagJobView),
        (status = 403, description = "Only DMs use Sourcebooks.", body = ErrorEnvelope),
        (status = 404, description = "No such job (only the latest are kept). Also while Sourcebooks is switched off.", body = ErrorEnvelope),
        (status = 429, description = "Too many requests at once.", body = ErrorEnvelope),
        (status = 503, description = "Sourcebooks isn't set up, or its service is unavailable.", body = ErrorEnvelope),
    ),
)]
pub async fn get_rag_job(
    State(state): State<AppState>,
    _: SameOriginFetch,
    _: RequireDm,
    current: CurrentViewer,
    ApiPath(id): ApiPath<String>,
) -> Result<Reply<RagJobView>, ApiError> {
    let grant = open(&state, &current).await?;
    if !ids::is_job_id(&id) {
        return Err(ApiError::not_found());
    }
    let job = state.rag.job(&id).await?;
    Ok(Reply::ok(project_rag(&grant, job)))
}

#[cfg(test)]
mod tests {
    use loreforge_domain::accounts::Role;
    use loreforge_domain::viewer::Viewer;

    use super::*;
    use crate::auth::AuthSession;

    fn session(role: Role) -> AuthSession {
        AuthSession {
            user_id: Uuid::from_u128(1),
            username: "gamemaster".to_owned(),
            display_name: "Gamemaster".to_owned(),
            role,
            token_hash: [0; 32],
        }
    }

    #[test]
    fn the_grant_follows_the_viewer_the_request_is_projected_for() {
        let dm = session(Role::Dm);
        let own = CurrentViewer {
            viewer: dm.viewer(),
            session: dm.clone(),
        };
        assert!(grant(&own).is_ok());

        // A DM viewing as a player: the DM's own session, the player's viewer (what
        // `CurrentViewer` resolves the `ViewAs` extension to). No grant, even without `RequireDm`.
        let viewing_as = CurrentViewer {
            viewer: Viewer::new(Uuid::from_u128(7), Role::Player),
            session: dm,
        };
        let refused = grant(&viewing_as).expect_err("view-as gets no grant");
        assert_eq!(
            (refused.status(), refused.code()),
            (StatusCode::FORBIDDEN, "forbidden")
        );

        let player = session(Role::Player);
        let refused = grant(&CurrentViewer {
            viewer: player.viewer(),
            session: player,
        })
        .expect_err("players get no grant");
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    }
}
