//! The Assistant module under Admin → Modules (ADR-155): the master switch, and what a DM needs
//! to see to set a model up. DM only, never under view-as. The cloud model's routes
//! (`routes/assistant_cloud.rs`) and those that install its model server
//! (`routes/listed_modules.rs`, for every module) sit beside these.
//!
//! The switch is the `assistant` row of the `modules` table; the view reads the rows, the key
//! file's non-secret fields and a two-second probe of the local model server. The model a DM picks
//! from the list compiled in, and a model server on another computer, are the `assistant_local`
//! row (ADR-161).

use axum::extract::State;
use loreforge_domain::accounts::NotPermitted;
use loreforge_domain::admin::{AdminGrant, authorize_admin};
use loreforge_domain::assistant::{
    AssistantCloudState, AssistantCloudView, AssistantLocalView, AssistantModuleView, AssistantProvider,
    LocalSource, SetAssistantLocalRequest, project_assistant_module, tools_supported,
};
use loreforge_domain::local_models::{self, Resolved};
use loreforge_domain::views::ErrorEnvelope;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::chat::cloud::{DEFAULT_DAILY_TOKEN_CEILING, DEFAULT_MODEL, MODEL_CHOICES};
use crate::chat::module::{self, Inputs};
use crate::chat::{ActiveSource, CloudError, ollama};
use crate::http::csrf::SameOriginFetch;
use crate::http::{ApiError, ApiJson, Reply};
use crate::services::accounts::begin_dm_write;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(get_assistant_module, set_assistant_module))
        .routes(api_routes!(set_assistant_local))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetAssistantModuleRequest {
    pub enabled: bool,
}

fn forbidden(_: NotPermitted) -> ApiError {
    ApiError::forbidden()
}

/// The module as a DM sees it now.
pub async fn module_view(
    state: &AppState,
    grant: &AdminGrant,
) -> Result<Reply<AssistantModuleView>, ApiError> {
    let inputs = module::load_inputs(state).await?;
    let active = state.chat.active();
    let enabled = inputs.on();

    let tuning = inputs.tuning_now();
    let picked = inputs.picked();
    let saved_key = inputs.local_choice.model.as_deref();
    let (source, url) = match inputs.local() {
        Some((source, settings)) => (
            match source {
                ActiveSource::LocalEnv => LocalSource::Env,
                ActiveSource::LocalRemote => LocalSource::Remote,
                _ => LocalSource::Manager,
            },
            Some(settings.url),
        ),
        None => (LocalSource::None, None),
    };
    let probe = match &url {
        Some(url) => Some(ollama::probe(&tuning.with_url(url.clone())).await),
        None => None,
    };
    let version = probe.as_ref().and_then(|probe| probe.version.clone());
    let local = AssistantLocalView {
        source,
        host: url.as_ref().and_then(host_of),
        model_id: if tuning.model_set_by_host {
            local_models::by_tag(&tuning.model).map(|model| model.key.to_owned())
        } else {
            Some(picked.model().key.to_owned())
        },
        model_set_by_host: tuning.model_set_by_host,
        choice_removed: !tuning.model_set_by_host && matches!(picked, Resolved::Removed(_)),
        models: local_models::options(saved_key, version.as_deref()),
        remote_url: inputs.local_choice.remote_url.clone(),
        model: tuning.model,
        num_ctx: tuning.num_ctx,
        reachable: probe.as_ref().map(|probe| probe.reachable),
        tools_supported: version.as_deref().and_then(tools_supported),
        version,
        model_ready: probe.and_then(|probe| probe.model_ready),
    };

    let file = inputs.cloud_file.as_ref().ok().and_then(Option::as_ref);
    let row_on = module::cloud_row_on(inputs.cloud_row.as_deref());
    let ceiling = file.map_or(DEFAULT_DAILY_TOKEN_CEILING, |file| file.daily_token_ceiling);
    let cloud_enabled = row_on && inputs.cloud_allowed;
    let state_now = if !cloud_enabled {
        AssistantCloudState::Off
    } else if file.is_none() {
        AssistantCloudState::KeyMissing
    } else if u64::from(ceiling) <= state.chat.spend().tokens_today(state.clock.now_ms()) {
        AssistantCloudState::OverCeiling
    } else {
        match state.chat.spend().last_error() {
            Some(CloudError::KeyRejected) => AssistantCloudState::KeyRejected,
            Some(CloudError::ModelNotFound) => AssistantCloudState::ModelNotFound,
            Some(CloudError::RateLimited) => AssistantCloudState::RateLimited,
            // Counted above against today's tokens: an old error from a day ago is gone.
            Some(CloudError::OverCeiling) | None => AssistantCloudState::On,
        }
    };
    let cloud = AssistantCloudView {
        allowed: inputs.cloud_allowed,
        enabled: cloud_enabled,
        key_set: file.is_some(),
        key_hint: file.map(|file| file.hint.clone()),
        model: file.map_or_else(|| DEFAULT_MODEL.to_owned(), |file| file.model.clone()),
        model_choices: MODEL_CHOICES.iter().map(|&id| id.to_owned()).collect(),
        include_sourcebooks: file.is_some_and(|file| file.include_sourcebooks),
        daily_token_ceiling: ceiling,
        state: state_now,
        budget_tokens: crate::chat::CLOUD_NUM_CTX,
    };
    let provider = match active.answering_source() {
        ActiveSource::LocalEnv | ActiveSource::LocalRemote | ActiveSource::LocalManaged => {
            AssistantProvider::Local
        }
        ActiveSource::Cloud => AssistantProvider::Cloud,
        ActiveSource::None => AssistantProvider::None,
    };
    Ok(Reply::ok(project_assistant_module(
        grant,
        AssistantModuleView {
            enabled,
            available: active.available,
            provider,
            local,
            cloud,
        },
    )))
}

/// `host:port` of a service URL: credentials, path and query are never shown.
fn host_of(url: &url::Url) -> Option<String> {
    let host = url.host_str()?;
    Some(match url.port_or_known_default() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    })
}

/// Whether the Assistant is on, which model answers, and what a DM needs to set one up (DM only).
/// Probes the local model server for two seconds at most.
#[utoipa::path(
    get, path = "/admin/modules/assistant", tag = "assistant", operation_id = "getAssistantModule",
    security(("session" = [])),
    responses(
        (status = 200, description = "The switch, the local model server and the cloud model.", body = AssistantModuleView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the Assistant.", body = ErrorEnvelope),
    ),
)]
pub async fn get_assistant_module(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
) -> Result<Reply<AssistantModuleView>, ApiError> {
    let grant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    module_view(&state, &grant).await
}

/// Switches the Assistant on or off for everyone (DM only). Off, the chat link is gone and no
/// chat reaches any model (running cloud answers end; the model stays set up for modules that
/// use one). On, it needs a model: a server set with `OLLAMA_URL`, one the module
/// manager installed, or the cloud model switched on. The cloud model's own switch is never
/// touched here.
#[utoipa::path(
    put, path = "/admin/modules/assistant", tag = "assistant", operation_id = "setAssistantModule",
    security(("session" = [])),
    request_body = SetAssistantModuleRequest,
    responses(
        (status = 200, description = "The module as it is now.", body = AssistantModuleView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the Assistant.", body = ErrorEnvelope),
        (status = 409, description = "No model is set up to switch on (`assistant_not_set_up`), or the module manager is installing or removing it (`busy`).", body = ErrorEnvelope),
    ),
)]
pub async fn set_assistant_module(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<SetAssistantModuleRequest>,
) -> Result<Reply<AssistantModuleView>, ApiError> {
    let grant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let mut inputs: Inputs = module::load_inputs(&state).await?;
    // Read again under the write lock: the rows may have changed since.
    inputs.row = crate::repo::modules::find_state(&mut *tx, module::KEY).await?;
    inputs.cloud_row = crate::repo::modules::find_state(&mut *tx, module::CLOUD_KEY).await?;
    if module::waiting(inputs.row.as_deref()) {
        return Err(ApiError::conflict(
            "busy",
            "The Assistant's model server is being installed or removed. Wait until that has finished.",
        ));
    }
    if request.enabled
        && inputs.manual.is_none()
        && inputs.remote().is_none()
        && inputs.cloud_on().is_none()
        && !state.chat.managed_installed()
    {
        return Err(ApiError::assistant_not_set_up());
    }
    // The model stays set up for modules that need one, so the switch no longer drops the cloud
    // provider: switching an Assistant that is on off ends running cloud chat answers here, and
    // refresh builds a fresh provider. Switching off one that is off already ends nothing.
    let revoked = !request.enabled && inputs.on();
    if revoked {
        super::assistant_cloud::revoke_running(&state);
    }
    let written = match module::set_enabled(&mut tx, request.enabled, state.clock.now_ms()).await {
        Ok(()) => tx.commit().await,
        Err(err) => Err(err),
    };
    if let Err(err) = written {
        // The revoked provider must not stay installed while the row still says on.
        if revoked {
            module::refresh(&state).await;
        }
        return Err(err.into());
    }
    tracing::info!(user = %auth.user_id, enabled = request.enabled, "the Assistant was switched");
    module::refresh(&state).await;
    module_view(&state, &grant).await
}

/// Picks the model the Assistant and DM suggestions ask a model server of your own for, and where
/// that server runs: this server's own (`remoteUrl` null) or another computer, by its address
/// (DM only, ADR-161). Neither switches the Assistant on or off. A model that isn't downloaded yet
/// shows as such on the card: the module manager downloads it with **Install again**, and on
/// another computer the DM runs `ollama pull`. Once the module manager has downloaded the new
/// model, Loreforge deletes the one it replaced from its own model server.
#[utoipa::path(
    put, path = "/admin/modules/assistant/local", tag = "assistant", operation_id = "setAssistantLocal",
    security(("session" = [])),
    request_body = SetAssistantLocalRequest,
    responses(
        (status = 200, description = "The module as it is now.", body = AssistantModuleView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the Assistant.", body = ErrorEnvelope),
        (status = 409, description = "The module manager is installing or removing a module (`busy`).", body = ErrorEnvelope),
        (status = 422, description = "The model isn't in the list or is retired (`assistant_local_model_invalid`), or the address isn't one (`assistant_server_invalid`).", body = ErrorEnvelope),
    ),
)]
pub async fn set_assistant_local(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<SetAssistantLocalRequest>,
) -> Result<Reply<AssistantModuleView>, ApiError> {
    let grant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    let remote = match request.remote_url.as_deref() {
        Some(raw) => Some(module::parse_remote_url(raw).map_err(|_| ApiError::assistant_server_invalid())?),
        None => None,
    };
    let mut tx = begin_dm_write(&state, &auth).await?;
    // A job pulls the model that was picked when it started: the pick waits for it.
    if crate::module_manager::any_waiting(&state, &mut tx).await? {
        return Err(crate::module_manager::busy());
    }
    let current = crate::repo::assistant_local::find(&mut *tx).await?;
    if !local_models::may_pick(&request.model, current.model.as_deref()) {
        return Err(ApiError::assistant_local_model_invalid());
    }
    crate::repo::assistant_local::save(
        &mut tx,
        &request.model,
        remote.as_ref().map(url::Url::as_str),
        state.clock.now_ms(),
    )
    .await?;
    tx.commit().await?;
    tracing::info!(
        user = %auth.user_id,
        model = %request.model,
        remote = remote.is_some(),
        "the Assistant's local model was set"
    );
    module::refresh(&state).await;
    crate::chat::cleanup::start(&state);
    module_view(&state, &grant).await
}
