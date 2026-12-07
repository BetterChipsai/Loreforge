//! The cloud model's routes under Admin → Modules (ADR-155): save the key and settings, switch
//! the model on or off, remove the key and test it. DM only, never under view-as.
//!
//! The key is write only. It lives in a file (`chat::cloud`), never in the database, a response, a
//! log or a backup. Switching the cloud on never touches the Assistant's own switch, and anything
//! that widens what leaves the network needs the DM's consent in the same request.
//!
//! A change that ends running answers (the key removed or replaced, the model switched off) makes
//! them end before it is committed, so no answer is sent after the request returns.

use axum::extract::State;
use loreforge_domain::accounts::NotPermitted;
use loreforge_domain::admin::{AdminGrant, authorize_admin};
use loreforge_domain::assistant::{
    AssistantCloudTestView, AssistantModuleView, SetAssistantCloudRequest, project_assistant_cloud_test,
};
use loreforge_domain::views::ErrorEnvelope;
use utoipa_axum::router::OpenApiRouter;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::RequireDm;
use crate::chat::cloud::{
    self, ClaudeProvider, CloudFile, CloudKey, DAILY_TOKEN_CEILING_RANGE, DEFAULT_DAILY_TOKEN_CEILING,
    DEFAULT_MODEL, key_hint, valid_key, valid_model,
};
use crate::chat::module;
use crate::http::{ApiError, ApiJson, Reply};
use crate::repo::modules;
use crate::routes::assistant::module_view;
use crate::services::accounts::begin_dm_write;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(api_routes!(
        set_assistant_cloud,
        delete_assistant_cloud_key,
        test_assistant_cloud
    ))
}

fn forbidden(_: NotPermitted) -> ApiError {
    ApiError::forbidden()
}

/// Reads the key file: `None` when there is none or it is damaged (the card shows the key as
/// missing and the log says why; a damaged file is never replaced by a change that carries no
/// key).
fn stored(state: &AppState) -> Result<Option<CloudFile>, ApiError> {
    match cloud::read(&state.config.data_dir) {
        Ok(file) => Ok(file),
        Err(cloud::FileError::Damaged) => {
            tracing::warn!("the cloud key file is damaged and was left as it is");
            Ok(None)
        }
        Err(err) => Err(ApiError::internal(err)),
    }
}

/// Ends the running cloud answers now (before the change that makes them wrong is committed).
pub(super) fn revoke_running(state: &AppState) {
    if let Some(provider) = &state.chat.active().cloud {
        provider.revoke();
    }
}

/// Puts the key file back as it was (`None`: there was none), after a change to it could not be
/// finished. Best effort: the log says when it fails.
fn restore_file(state: &AppState, previous: Option<&CloudFile>) {
    restore_in(&state.config.data_dir, previous);
}

fn restore_in(data_dir: &std::path::Path, previous: Option<&CloudFile>) {
    let result = match previous {
        Some(file) => cloud::write(data_dir, file),
        None => cloud::remove(data_dir),
    };
    if result.is_err() {
        tracing::error!("the cloud key file could not be put back after a failed change");
    }
}

/// Saves the cloud model's key and settings, and switches it on or off (DM only). Every field is
/// optional; what is left out stays as it is. The key is never returned, and saving one does not
/// switch the cloud on. Switching on, ticking the rulebook option and replacing the key while the
/// cloud is on each need `acknowledge: true` in the same request. The Assistant's own switch is
/// never changed here.
#[utoipa::path(
    put, path = "/admin/modules/assistant/cloud", tag = "assistant", operation_id = "setAssistantCloud",
    security(("session" = [])),
    request_body = SetAssistantCloudRequest,
    responses(
        (status = 200, description = "The module as it is now.", body = AssistantModuleView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the Assistant.", body = ErrorEnvelope),
        (status = 409, description = "The host turned the cloud model off (`assistant_cloud_off`), or switching it on needs a saved key (`assistant_key_missing`).", body = ErrorEnvelope),
        (status = 422, description = "The consent is missing (`assistant_cloud_unconfirmed`), the key or model id is not valid (`assistant_key_invalid`, `assistant_model_invalid`), the ceiling is out of range (`invalid_number`), or the key would travel over plain http (`assistant_insecure_transport`).", body = ErrorEnvelope),
    ),
)]
pub async fn set_assistant_cloud(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<SetAssistantCloudRequest>,
) -> Result<Reply<AssistantModuleView>, ApiError> {
    let grant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let now = state.clock.now_ms();

    // 1. The host's switch.
    let enabling = request.enabled == Some(true);
    if enabling && !state.config.assistant_cloud_allowed {
        return Err(ApiError::assistant_cloud_off());
    }
    // 2. What is valid.
    if let Some(key) = &request.key
        && !valid_key(key)
    {
        return Err(ApiError::assistant_key_invalid());
    }
    if let Some(model) = &request.model
        && !valid_model(model)
    {
        return Err(ApiError::assistant_model_invalid());
    }
    if let Some(ceiling) = request.daily_token_ceiling
        && !DAILY_TOKEN_CEILING_RANGE.contains(&ceiling)
    {
        return Err(ApiError::invalid_field(
            "invalid_number",
            "This number is out of range.",
            "dailyTokenCeiling",
        ));
    }
    // 3. Consent, a key, and a safe road for the key.
    let row_on = module::cloud_row_on(modules::find_state(&mut *tx, module::CLOUD_KEY).await?.as_deref());
    let existing = stored(&state)?;
    let disabling = request.enabled == Some(false);
    let replaces_key_while_on = request.key.is_some() && row_on && !disabling;
    let widens = enabling || request.include_sourcebooks == Some(true) || replaces_key_while_on;
    if widens && request.acknowledge != Some(true) {
        return Err(ApiError::assistant_cloud_unconfirmed());
    }
    if request.key.is_some() && !state.config.oauth_transport_ok() {
        return Err(ApiError::assistant_insecure_transport());
    }
    let key = match (&request.key, &existing) {
        (Some(key), _) => Some(CloudKey::new(key.clone())),
        (None, Some(file)) => Some(file.key.clone()),
        (None, None) => None,
    };
    let touches_settings = request.key.is_some()
        || request.model.is_some()
        || request.include_sourcebooks.is_some()
        || request.daily_token_ceiling.is_some();
    if (enabling || touches_settings) && key.is_none() {
        return Err(ApiError::assistant_key_missing());
    }

    // 4. The file, before the row. If the commit fails the row still says what it said, and a
    //    file with no row on is inert.
    let mut written = None;
    if let (Some(key), true) = (key, touches_settings || enabling) {
        let previous = existing.as_ref();
        let file = CloudFile {
            hint: key_hint(key.expose()),
            key,
            model: request
                .model
                .clone()
                .or_else(|| previous.map(|file| file.model.clone()))
                .unwrap_or_else(|| DEFAULT_MODEL.to_owned()),
            include_sourcebooks: request
                .include_sourcebooks
                .or_else(|| previous.map(|file| file.include_sourcebooks))
                .unwrap_or(false),
            daily_token_ceiling: request
                .daily_token_ceiling
                .or_else(|| previous.map(|file| file.daily_token_ceiling))
                .unwrap_or(DEFAULT_DAILY_TOKEN_CEILING),
            acknowledged_at: if widens {
                now
            } else {
                previous.map_or(0, |file| file.acknowledged_at)
            },
        };
        cloud::write(&state.config.data_dir, &file).map_err(ApiError::internal)?;
        written = Some(file);
    }
    // 5. The row (the cloud's own, never the Assistant's), and the end of what must not go on.
    if let Some(on) = request.enabled
        && let Err(err) = modules::set_state(
            &mut tx,
            module::CLOUD_KEY,
            if on { "installed" } else { "not_installed" },
            now,
        )
        .await
    {
        if written.is_some() {
            restore_file(&state, existing.as_ref());
        }
        module::refresh(&state).await;
        return Err(err.into());
    }
    let key_changed = request.key.as_ref().is_some_and(|new| {
        existing
            .as_ref()
            .is_none_or(|file| file.key.expose() != new.as_str())
    });
    // Narrowing ends running answers too: a turn keeps the provider and limits it started with,
    // so it would otherwise go on sending what was just switched off or past a lowered ceiling.
    let unticks_sourcebooks = request.include_sourcebooks == Some(false)
        && existing.as_ref().is_some_and(|file| file.include_sourcebooks);
    let lowers_ceiling = request
        .daily_token_ceiling
        .zip(existing.as_ref().map(|file| file.daily_token_ceiling))
        .is_some_and(|(new, old)| new < old);
    if (disabling && row_on) || key_changed || unticks_sourcebooks || lowers_ceiling {
        revoke_running(&state);
    }
    if let Err(err) = tx.commit().await {
        // The old answers are over; the chat is rebuilt from what the rows say, and the file is
        // put back as it was.
        if written.is_some() {
            restore_file(&state, existing.as_ref());
        }
        module::refresh(&state).await;
        return Err(err.into());
    }
    if request.key.is_some() || request.model.is_some() || request.enabled.is_some() {
        state.chat.spend().clear_error();
    }
    tracing::info!(
        user = %auth.user_id,
        enabled = ?request.enabled,
        key = request.key.is_some(),
        "the cloud model's settings were changed"
    );
    module::refresh(&state).await;
    module_view(&state, &grant).await
}

/// Removes the cloud model's key and switches the cloud model off (DM only). Running cloud answers
/// end at once. The Assistant's own switch is not changed.
#[utoipa::path(
    delete, path = "/admin/modules/assistant/cloud/key", tag = "assistant", operation_id = "deleteAssistantCloudKey",
    security(("session" = [])),
    responses(
        (status = 200, description = "The module as it is now.", body = AssistantModuleView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the Assistant.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_assistant_cloud_key(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<AssistantModuleView>, ApiError> {
    let grant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    // The file first, so a crash after the commit never leaves the key on disk: with no key a row
    // that says on is off (the card says the key is missing). The old file is kept in memory and
    // put back if the row or the commit then fails.
    let previous = stored(&state)?;
    cloud::remove(&state.config.data_dir).map_err(ApiError::internal)?;
    if let Err(err) =
        modules::set_state(&mut tx, module::CLOUD_KEY, "not_installed", state.clock.now_ms()).await
    {
        restore_file(&state, previous.as_ref());
        module::refresh(&state).await;
        return Err(err.into());
    }
    revoke_running(&state);
    if let Err(err) = tx.commit().await {
        restore_file(&state, previous.as_ref());
        module::refresh(&state).await;
        return Err(err.into());
    }
    state.chat.spend().clear_error();
    tracing::info!(user = %auth.user_id, "the cloud model's key was removed");
    module::refresh(&state).await;
    module_view(&state, &grant).await
}

/// Asks the Claude API whether the saved key and model work, spending no tokens (DM only).
#[utoipa::path(
    post, path = "/admin/modules/assistant/cloud/test", tag = "assistant", operation_id = "testAssistantCloud",
    security(("session" = [])),
    responses(
        (status = 200, description = "What the API said, as a state the card can show.", body = AssistantCloudTestView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the Assistant.", body = ErrorEnvelope),
        (status = 409, description = "No key is saved (`assistant_key_missing`).", body = ErrorEnvelope),
    ),
)]
pub async fn test_assistant_cloud(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<AssistantCloudTestView>, ApiError> {
    let grant: AdminGrant = authorize_admin(&auth.viewer()).map_err(forbidden)?;
    let Some(file) = stored(&state)? else {
        return Err(ApiError::assistant_key_missing());
    };
    let provider = match state.chat.cloud_base() {
        Some(base) => ClaudeProvider::serving(&file, base),
        None => ClaudeProvider::new(&file),
    }
    .with_spend(std::sync::Arc::clone(state.chat.spend()));
    let result = provider.check().await;
    Ok(Reply::ok(project_assistant_cloud_test(
        &grant,
        AssistantCloudTestView {
            ok: result.ok,
            state: result.state,
            max_input_tokens: result.max_input_tokens,
        },
    )))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn file(model: &str) -> CloudFile {
        CloudFile {
            key: CloudKey::new("sk-ant-0123456789abcdefghij"),
            hint: "ghij".to_owned(),
            model: model.to_owned(),
            include_sourcebooks: false,
            daily_token_ceiling: 100_000,
            acknowledged_at: 1,
        }
    }

    #[test]
    fn a_failed_change_puts_the_old_file_back_or_removes_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let old = file("claude-opus-5-5");
        // A new file was written over an old one: the old one returns.
        cloud::write(dir.path(), &file("claude-haiku-5-5")).unwrap();
        restore_in(dir.path(), Some(&old));
        assert_eq!(cloud::read(dir.path()).unwrap(), Some(old.clone()));
        // The old file was removed (a delete that failed to commit): it returns.
        cloud::remove(dir.path()).unwrap();
        restore_in(dir.path(), Some(&old));
        assert_eq!(cloud::read(dir.path()).unwrap(), Some(old));
        // There was none before: the new one goes.
        restore_in(dir.path(), None);
        assert_eq!(cloud::read(dir.path()).unwrap(), None);
    }
}
