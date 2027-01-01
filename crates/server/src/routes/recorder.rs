//! The Discord recorder (ADR-165): its card on the modules page (the bot's token, the switch, the
//! invitation), and the recordings it made.
//!
//! DM only: a recording is everything that was said at the table. The recordings stay within reach
//! while the recorder is switched off.

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use loreforge_domain::admin::{AdminGrant, authorize_admin};
use loreforge_domain::recorder::{
    LiveRecordingState, LiveRecordingView, LiveSpeakerView, RecorderBotView, RecorderFailure,
    RecorderModuleView, RecorderServerView, RecorderState, RecorderTurnedAwayView, RecordingEnd,
    RecordingTrackView, RecordingView, RecordingsView, SetRecorderRequest, project_recorder,
};
use loreforge_domain::views::ErrorEnvelope;
use loreforge_recorder::{
    Connection, Live, LiveState, Reason, Recording, Refusal, Refused, RestError, Status, Token, invitation,
};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::{AuthSession, RequireDm};
use crate::http::csrf::SameOriginFetch;
use crate::http::media::{AudioFile, TrackArchive};
use crate::http::{ApiError, ApiJson, ApiPath, NoContent, Reply};
use crate::recorder::{RemoveError, token, zip};
use crate::repo::modules;
use crate::services::accounts::begin_dm_write;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(api_routes!(get_recorder_module, set_recorder_module))
        .routes(api_routes!(delete_recorder_token))
        .routes(api_routes!(invite_recorder))
        .routes(api_routes!(leave_recorder_server))
        .routes(api_routes!(list_recordings))
        .routes(api_routes!(stop_recording))
        .routes(api_routes!(delete_recording))
        .routes(api_routes!(play_recording_track))
        .routes(api_routes!(download_recording))
}

fn grant(auth: &AuthSession) -> Result<AdminGrant, ApiError> {
    authorize_admin(&auth.viewer()).map_err(|_| ApiError::forbidden())
}

fn recording_in_progress() -> ApiError {
    ApiError::conflict(
        "recording_in_progress",
        "A recording is running. Try again when it has ended.",
    )
}

fn token_missing() -> ApiError {
    ApiError::conflict("recorder_token_missing", "Save the bot's token first.")
}

async fn module_view(state: &AppState, grant: &AdminGrant) -> Result<Reply<RecorderModuleView>, ApiError> {
    let enabled = modules::recorder_enabled(&state.db.reader).await?;
    let token = token::read(&state.config.data_dir);
    let status = state.recorder.status();
    let recorder_state = match (&token, enabled, &status) {
        (Err(_), ..) => RecorderState::TokenUnreadable,
        (Ok(None), ..) | (_, false, _) => RecorderState::Off,
        (_, _, None) => RecorderState::Connecting,
        (_, _, Some(status)) => match &status.connection {
            Connection::Connecting { problem: None } => RecorderState::Connecting,
            Connection::Connecting { problem: Some(_) } => RecorderState::Unreachable,
            Connection::Online => RecorderState::Online,
            Connection::Refused(Refusal::Token) => RecorderState::TokenRefused,
            Connection::Refused(Refusal::Other(_)) => RecorderState::Refused,
        },
    };
    let has_recordings = !state.recorder.finished().await.is_empty();
    let view = RecorderModuleView {
        enabled,
        state: recorder_state,
        token_hint: token.ok().flatten().map(|token| token.hint().to_owned()),
        recording: status.as_ref().is_some_and(|status| status.recording.is_some()),
        has_recordings,
        ..bot_view(status)
    };
    Ok(Reply::ok(project_recorder(grant, view)))
}

/// The parts of the card's view that the running bot knows.
fn bot_view(status: Option<Status>) -> RecorderModuleView {
    let (bot, servers, inviting_until, turned_away, last_refusal) = match status {
        Some(status) => (
            status.application,
            status.servers,
            status.inviting_until,
            status.turned_away,
            status.last_refusal,
        ),
        None => (None, Vec::new(), None, None, None),
    };
    RecorderModuleView {
        enabled: false,
        state: RecorderState::Off,
        token_hint: None,
        bot: bot.map(|bot| RecorderBotView {
            id: bot.id.to_string(),
            invite_url: invitation(bot.id),
            name: bot.name,
            needs_code_grant: bot.needs_code_grant,
        }),
        servers: servers
            .into_iter()
            .map(|server| RecorderServerView {
                id: server.id.to_string(),
                name: server.name,
                commands: server.commands,
            })
            .collect(),
        inviting_until,
        turned_away: turned_away.map(|server| RecorderTurnedAwayView {
            name: server.name,
            at: server.at,
        }),
        last_failure: last_refusal.and_then(failure),
        recording: false,
        has_recordings: false,
    }
}

/// What kept a recording from starting, if a DM can do something about it here. The rest was
/// answered on Discord.
fn failure(refused: Refused) -> Option<RecorderFailure> {
    match refused {
        Refused::NoAnswer => Some(RecorderFailure::NoAnswer),
        Refused::NoUdp => Some(RecorderFailure::NoUdp),
        Refused::Disk => Some(RecorderFailure::Disk),
        Refused::Failed => Some(RecorderFailure::Other),
        Refused::NotInVoice | Refused::Running | Refused::NotRunning | Refused::Outside | Refused::Busy => {
            None
        }
    }
}

/// The Discord recorder's set-up and what its bot is doing (DM only).
#[utoipa::path(
    get, path = "/admin/modules/discord-recorder", tag = "recorder", operation_id = "getRecorderModule",
    security(("session" = [])),
    responses(
        (status = 200, description = "The recorder.", body = RecorderModuleView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the recorder.", body = ErrorEnvelope),
    ),
)]
pub async fn get_recorder_module(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<RecorderModuleView>, ApiError> {
    let grant = grant(&auth)?;
    module_view(&state, &grant).await
}

/// Saves the bot's token, and switches the recorder on or off (DM only). A new token is checked
/// with Discord before it is saved, and switches the recorder on unless `enabled` is `false`. It is
/// never returned. Switching off, or another token, ends a recording that runs and keeps it.
#[utoipa::path(
    put, path = "/admin/modules/discord-recorder", tag = "recorder", operation_id = "setRecorderModule",
    security(("session" = [])),
    request_body = SetRecorderRequest,
    responses(
        (status = 200, description = "The recorder as it is now.", body = RecorderModuleView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the recorder.", body = ErrorEnvelope),
        (status = 409, description = "Switching on needs a token (`recorder_token_missing`).", body = ErrorEnvelope),
        (status = 422, description = "That isn't a bot's token (`recorder_token_invalid`), Discord doesn't accept it (`recorder_token_refused`), or it would travel over plain http (`recorder_insecure_transport`).", body = ErrorEnvelope),
        (status = 502, description = "Discord can't be reached, so the token can't be checked (`recorder_discord_unreachable`).", body = ErrorEnvelope),
    ),
)]
pub async fn set_recorder_module(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<SetRecorderRequest>,
) -> Result<Reply<RecorderModuleView>, ApiError> {
    let grant = grant(&auth)?;
    let new = match &request.token {
        Some(text) => Some(checked_token(&state, text).await?),
        None => None,
    };
    let enabled = request.enabled.or(new.is_some().then_some(true));
    if let Some(enabled) = enabled {
        let data_dir = &state.config.data_dir;
        let mut tx = begin_dm_write(&state, &auth).await?;
        let previous = token::read(data_dir);
        if enabled && new.is_none() && !matches!(previous, Ok(Some(_))) {
            return Err(token_missing());
        }
        // The file before the row: a token with no row that says on is never used.
        if let Some(token) = &new {
            token::write(data_dir, token).map_err(ApiError::internal)?;
        }
        let stored = async {
            modules::set_recorder(&mut tx, enabled, state.clock.now_ms()).await?;
            tx.commit().await
        };
        if let Err(err) = stored.await {
            if new.is_some() {
                let restored = match previous {
                    Ok(Some(token)) => token::write(data_dir, &token),
                    _ => token::remove(data_dir),
                };
                if restored.is_err() {
                    tracing::error!("the Discord bot's token could not be put back after a failed change");
                }
            }
            return Err(err.into());
        }
        tracing::info!(user = %auth.user_id, enabled, token = new.is_some(), "the Discord recorder was changed");
        state.recorder.refresh(&state.db).await;
    }
    module_view(&state, &grant).await
}

/// A token that Discord accepts.
async fn checked_token(state: &AppState, text: &str) -> Result<Token, ApiError> {
    if !state.config.oauth_transport_ok() {
        return Err(ApiError::invalid_field(
            "recorder_insecure_transport",
            "Sign in over HTTPS to save a token.",
            "token",
        ));
    }
    let token = Token::parse(text).ok_or_else(|| {
        ApiError::invalid_field(
            "recorder_token_invalid",
            "This isn't a bot's token. Copy it again from the Bot page.",
            "token",
        )
    })?;
    match state.recorder.check(token.clone()).await {
        Ok(_) => Ok(token),
        Err(RestError::Token) => Err(ApiError::invalid_field(
            "recorder_token_refused",
            "Discord doesn't accept this token. Reset it on the Bot page and copy the new one.",
            "token",
        )),
        Err(err) => {
            tracing::warn!(error = %err, "a Discord bot's token could not be checked");
            Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "recorder_discord_unreachable",
                "Discord couldn't be reached. Try again in a moment.",
            ))
        }
    }
}

/// Removes the bot's token and switches the recorder off (DM only). A recording that runs is ended
/// and kept. The bot stays a member of its servers until somebody removes it there.
#[utoipa::path(
    delete, path = "/admin/modules/discord-recorder/token", tag = "recorder", operation_id = "deleteRecorderToken",
    security(("session" = [])),
    responses(
        (status = 200, description = "The recorder as it is now.", body = RecorderModuleView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the recorder.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_recorder_token(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<RecorderModuleView>, ApiError> {
    let grant = grant(&auth)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    modules::set_recorder(&mut tx, false, state.clock.now_ms()).await?;
    // Before the commit: whoever is told that the token is gone can rely on it. With the row still
    // on and no token, the bot stays off too.
    token::remove(&state.config.data_dir).map_err(ApiError::internal)?;
    let committed = tx.commit().await;
    tracing::info!(user = %auth.user_id, "the Discord bot's token was removed");
    // Also if the commit failed: the token is gone, so the bot may not stay signed in with it.
    state.recorder.refresh(&state.db).await;
    committed?;
    module_view(&state, &grant).await
}

/// Lets the bot be added to servers for the next hour (DM only). Added at any other time, it leaves
/// again at once, so nobody else can use the bot with its invitation.
#[utoipa::path(
    post, path = "/admin/modules/discord-recorder/invitation", tag = "recorder", operation_id = "inviteRecorder",
    security(("session" = [])),
    responses(
        (status = 204, description = "The bot stays where it is added within the hour."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the recorder.", body = ErrorEnvelope),
        (status = 409, description = "The recorder is switched off (`recorder_off`).", body = ErrorEnvelope),
    ),
)]
pub async fn invite_recorder(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<NoContent, ApiError> {
    grant(&auth)?;
    if !state.recorder.invite() {
        return Err(ApiError::conflict(
            "recorder_off",
            "Switch the recorder on first.",
        ));
    }
    tracing::info!(user = %auth.user_id, "the Discord bot may be added to servers for an hour");
    Ok(NoContent::new())
}

/// Takes the bot off a server (DM only).
#[utoipa::path(
    delete, path = "/admin/modules/discord-recorder/servers/{server}", tag = "recorder",
    operation_id = "leaveRecorderServer",
    security(("session" = [])),
    params(("server" = String, Path, description = "The server's id on Discord.")),
    responses(
        (status = 204, description = "The bot leaves."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs set up the recorder.", body = ErrorEnvelope),
        (status = 404, description = "The bot isn't there.", body = ErrorEnvelope),
    ),
)]
pub async fn leave_recorder_server(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(server): ApiPath<u64>,
) -> Result<NoContent, ApiError> {
    grant(&auth)?;
    let member = state
        .recorder
        .status()
        .is_some_and(|status| status.servers.iter().any(|known| known.id == server));
    if !member {
        return Err(ApiError::not_found());
    }
    state.recorder.leave(server);
    tracing::info!(user = %auth.user_id, "the Discord bot was taken off a server");
    Ok(NoContent::new())
}

fn live_view(live: Live) -> LiveRecordingView {
    LiveRecordingView {
        id: live.id,
        state: match live.state {
            LiveState::Joining => LiveRecordingState::Joining,
            LiveState::Recording => LiveRecordingState::Recording,
            LiveState::Ending => LiveRecordingState::Ending,
        },
        server: live.server.name,
        channel: live.channel.name,
        started_at: live.started_at,
        people: live.people.try_into().unwrap_or(u32::MAX),
        speakers: live
            .tracks
            .into_iter()
            .map(|spoken| LiveSpeakerView {
                id: spoken.user.to_string(),
                name: spoken.name,
                spoken_ms: spoken.spoken_ms,
            })
            .collect(),
    }
}

fn recording_view(recording: Recording) -> RecordingView {
    RecordingView {
        id: recording.id,
        server: recording.server.name,
        channel: recording.channel.name,
        started_at: recording.started_at,
        started_by: recording.started_by,
        duration_ms: recording.duration_ms,
        ended: match recording.reason {
            Some(Reason::Stopped) => RecordingEnd::Stopped,
            Some(Reason::Empty) => RecordingEnd::Empty,
            Some(Reason::TooLong) => RecordingEnd::TooLong,
            Some(Reason::Disk) => RecordingEnd::Disk,
            Some(Reason::Removed) => RecordingEnd::Removed,
            Some(Reason::Lost) => RecordingEnd::Lost,
            Some(Reason::Interrupted) | None => RecordingEnd::Interrupted,
        },
        size_bytes: recording.tracks.iter().map(|track| track.size).sum(),
        tracks: recording
            .tracks
            .into_iter()
            .map(|track| RecordingTrackView {
                id: track.user.to_string(),
                name: track.name,
                size_bytes: track.size,
                spoken_ms: track.spoken_ms,
            })
            .collect(),
    }
}

/// The recordings, the newest first, and the one that runs (DM only). They are also there while the
/// recorder is switched off.
#[utoipa::path(
    get, path = "/recordings", tag = "recorder", operation_id = "listRecordings",
    security(("session" = [])),
    responses(
        (status = 200, description = "The recordings.", body = RecordingsView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs hear recordings.", body = ErrorEnvelope),
    ),
)]
pub async fn list_recordings(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<RecordingsView>, ApiError> {
    let grant = grant(&auth)?;
    let switched_on = modules::recorder_enabled(&state.db.reader).await?;
    let enabled = switched_on && matches!(token::read(&state.config.data_dir), Ok(Some(_)));
    // The one that runs first: if it ends in between, it is in the list as well, not in neither.
    let live = state.recorder.status().and_then(|status| status.recording);
    let recordings = state.recorder.finished().await;
    let view = RecordingsView {
        enabled,
        live: live
            .filter(|live| recordings.iter().all(|recording| recording.id != live.id))
            .map(live_view),
        recordings: recordings.into_iter().map(recording_view).collect(),
        free_bytes: state.updates.disk().free_bytes,
    };
    Ok(Reply::ok(project_recorder(&grant, view)))
}

/// Ends the recording that runs, like `/stop` on Discord, and answers when its files are finished
/// or after a few seconds (DM only). Without one, nothing happens.
#[utoipa::path(
    post, path = "/recordings/stop", tag = "recorder", operation_id = "stopRecording",
    security(("session" = [])),
    responses(
        (status = 204, description = "No recording runs any more, or it is being finished."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs stop recordings here.", body = ErrorEnvelope),
    ),
)]
pub async fn stop_recording(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<NoContent, ApiError> {
    grant(&auth)?;
    state.recorder.stop().await;
    Ok(NoContent::new())
}

/// Deletes a recording and its files for good (DM only).
#[utoipa::path(
    delete, path = "/recordings/{id}", tag = "recorder", operation_id = "deleteRecording",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "The recording.")),
    responses(
        (status = 204, description = "It is gone."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs delete recordings.", body = ErrorEnvelope),
        (status = 404, description = "No such recording.", body = ErrorEnvelope),
        (status = 409, description = "It is still running (`recording_in_progress`).", body = ErrorEnvelope),
    ),
)]
pub async fn delete_recording(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    grant(&auth)?;
    match state.recorder.remove(id).await {
        Ok(true) => {
            tracing::info!(user = %auth.user_id, recording = %id, "a recording was deleted");
            Ok(NoContent::new())
        }
        Ok(false) => Err(ApiError::not_found()),
        Err(RemoveError::Running) => Err(recording_in_progress()),
        Err(err @ RemoveError::Io(_)) => Err(ApiError::internal(err)),
    }
}

/// What one person said in a recording, as an Ogg Opus file to play or save (DM only). `Range`
/// requests are answered, so a player can jump.
#[utoipa::path(
    get, path = "/recordings/{id}/tracks/{track}", tag = "recorder", operation_id = "playRecordingTrack",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "The recording."),
        ("track" = String, Path, description = "The person's id on Discord."),
    ),
    responses(
        (status = 200, description = "The whole file.", content_type = "audio/ogg", body = Vec<u8>),
        (status = 206, description = "The part that was asked for.", content_type = "audio/ogg", body = Vec<u8>),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs hear recordings.", body = ErrorEnvelope),
        (status = 404, description = "No such recording or person in it.", body = ErrorEnvelope),
        (status = 416, description = "The part that was asked for is beyond the end."),
    ),
)]
pub async fn play_recording_track(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    ApiPath((id, track)): ApiPath<(Uuid, u64)>,
    headers: HeaderMap,
) -> Result<AudioFile, ApiError> {
    let grant = grant(&auth)?;
    let (_, file) = state
        .recorder
        .open(id, track)
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(ApiError::not_found)?;
    AudioFile::new(&grant, file, &format!("{}-{track}", id.simple()), &headers)
        .await
        .map_err(ApiError::internal)
}

/// A recording as a ZIP file with one Ogg Opus file per person, all of the same length (DM only).
#[utoipa::path(
    get, path = "/recordings/{id}/archive", tag = "recorder", operation_id = "downloadRecording",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "The recording.")),
    responses(
        (status = 200, description = "The archive.", content_type = "application/zip", body = Vec<u8>),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs download recordings.", body = ErrorEnvelope),
        (status = 404, description = "No such recording.", body = ErrorEnvelope),
    ),
)]
pub async fn download_recording(
    State(state): State<AppState>,
    _: SameOriginFetch,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<TrackArchive, ApiError> {
    let grant = grant(&auth)?;
    let recording = state.recorder.get(id).await.ok_or_else(ApiError::not_found)?;
    let names = zip::file_names(recording.tracks.iter().map(|track| track.name.as_str()), "ogg");
    let mut files = Vec::new();
    for (track, name) in recording.tracks.iter().zip(names) {
        let (track, file) = state
            .recorder
            .open(id, track.user)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(ApiError::not_found)?;
        let entry = zip::Entry {
            name,
            size: track.size,
            crc32: track.crc32,
        };
        files.push((entry, file));
    }
    tracing::info!(user = %auth.user_id, recording = %id, "a DM downloaded a recording");
    TrackArchive::new(&grant, files, recording.started_at).map_err(ApiError::internal)
}
