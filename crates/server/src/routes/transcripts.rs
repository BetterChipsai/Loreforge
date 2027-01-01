//! Transcripts of sessions (ADR-164): a DM adds the recordings of a session, one for each player,
//! and reads and corrects what was said. The speech-to-text module does the listening
//! (`crate::speech`).
//!
//! DM only, in the DM's own view: `RequireDm` refuses players and view-as, and every DM sees every
//! transcript. No other endpoint, and no tool of an AI agent, reads any of this.

use axum::extract::rejection::QueryRejection;
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::{HeaderMap, header};
use loreforge_domain::transcripts::{
    MAX_RECORDINGS, SpokenLanguage, TranscriptRecord, TranscriptView, TranscriptsGrant, TranscriptsView,
    authorize_transcripts, file_name, parse_line, parse_speaker, parse_title, project_transcript,
    project_transcripts,
};
use loreforge_domain::views::ErrorEnvelope;
use loreforge_domain::visibility::Projected;
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::api_routes;
use crate::app::AppState;
use crate::auth::{AuthSession, RequireDm};
use crate::http::{ApiError, ApiJson, ApiPath, NoContent, Reply};
use crate::repo::transcripts::{self as repo, NewRecording, Settings};
use crate::services::accounts::begin_dm_write;
use crate::speech::reply::SpeechSound;
use crate::speech::{self, OnItsWay};

pub fn router() -> OpenApiRouter<AppState> {
    // A recording is passed on as it arrives, up to the service's own limit.
    let uploads = OpenApiRouter::new()
        .routes(api_routes!(add_recording))
        .layer(DefaultBodyLimit::disable());
    OpenApiRouter::new()
        .routes(api_routes!(get_transcripts, create_transcript))
        .routes(api_routes!(get_transcript, update_transcript, delete_transcript))
        .routes(api_routes!(update_recording, delete_recording))
        .routes(api_routes!(transcribe_recording))
        .routes(api_routes!(play_recording))
        .routes(api_routes!(update_transcript_line, delete_transcript_line))
        .merge(uploads)
}

/// A new transcript, still without recordings.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateTranscriptRequest {
    /// 1 to 200 characters.
    pub title: String,
    /// The session log it belongs to.
    #[serde(default)]
    pub page_id: Option<Uuid>,
    /// The language the session was held in.
    pub language: SpokenLanguage,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateTranscriptRequest {
    /// 1 to 200 characters.
    pub title: String,
    pub page_id: Option<Uuid>,
    /// For recordings that are transcribed from now on.
    pub language: SpokenLanguage,
    /// Whether the recordings stay. Otherwise each goes a week after it was transcribed.
    pub keep_audio: bool,
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct AddRecordingQuery {
    /// Who speaks in it, in 1 to 80 characters.
    pub speaker: String,
    /// The name of the file, to recognize it by.
    #[serde(default)]
    pub file_name: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateRecordingRequest {
    /// Who speaks in it, in 1 to 80 characters.
    pub speaker: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateTranscriptLineRequest {
    /// 1 to 2,000 characters.
    pub text: String,
}

/// The recording's bytes.
#[derive(ToSchema)]
#[schema(value_type = String, format = Binary)]
#[allow(dead_code)]
pub struct RecordingFile(Vec<u8>);

fn grant(auth: &AuthSession) -> Result<TranscriptsGrant, ApiError> {
    authorize_transcripts(&auth.viewer()).map_err(|_| ApiError::forbidden())
}

async fn find(state: &AppState, id: Uuid) -> Result<TranscriptRecord, ApiError> {
    repo::find(&state.db.reader, id)
        .await?
        .ok_or_else(ApiError::not_found)
}

async fn view(
    state: &AppState,
    grant: &TranscriptsGrant,
    id: Uuid,
) -> Result<Projected<TranscriptView>, ApiError> {
    let record = find(state, id).await?;
    let recordings = repo::recordings(&state.db.reader, Some(id)).await?;
    let lines = repo::lines(&state.db.reader, id).await?;
    Ok(project_transcript(grant, &record, &recordings, lines))
}

/// Checks what a DM set. The page is looked up under the write lock.
async fn settings(
    conn: &mut sqlx::SqliteConnection,
    title: &str,
    page: Option<Uuid>,
    language: SpokenLanguage,
    keep_audio: bool,
) -> Result<Settings, ApiError> {
    let title = parse_title(title).ok_or_else(|| {
        ApiError::invalid_field("invalid_title", "A title has 1 to 200 characters.", "title")
    })?;
    if let Some(page) = page
        && !repo::is_session_log(&mut *conn, page).await?
    {
        return Err(ApiError::invalid_session_log());
    }
    Ok(Settings {
        title,
        page,
        language,
        keep_audio,
    })
}

/// Deletes sound at the service. What fails now is found by the hourly tidying.
fn forget_sound(state: &AppState, recordings: Vec<Uuid>) {
    let state = state.clone();
    tokio::spawn(async move {
        if !speech::installed(&state).await.unwrap_or(false) {
            return;
        }
        for id in recordings {
            if let Err(err) = state.speech.delete(id).await {
                tracing::warn!(recording = %id, error = %err, "a recording's sound couldn't be deleted yet");
            }
        }
    });
}

/// Every transcript, and whether recordings can be added now (DM only).
#[utoipa::path(
    get, path = "/transcripts", tag = "transcripts", operation_id = "getTranscripts",
    security(("session" = [])),
    responses(
        (status = 200, description = "The module's state and the transcripts, newest first.", body = TranscriptsView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
    ),
)]
pub async fn get_transcripts(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
) -> Result<Reply<TranscriptsView>, ApiError> {
    let grant = grant(&auth)?;
    let facts = speech::facts(&state).await?;
    let mut recordings = repo::recordings(&state.db.reader, None).await?;
    let transcripts: Vec<_> = repo::list(&state.db.reader)
        .await?
        .into_iter()
        .map(|transcript| {
            let (its, others) = std::mem::take(&mut recordings)
                .into_iter()
                .partition(|recording| recording.transcript == transcript.id);
            recordings = others;
            (transcript, its)
        })
        .collect();
    Ok(Reply::ok(project_transcripts(&grant, facts, &transcripts)))
}

/// Starts a transcript. Its recordings follow, one request each (DM only).
#[utoipa::path(
    post, path = "/transcripts", tag = "transcripts", operation_id = "createTranscript",
    security(("session" = [])),
    request_body = CreateTranscriptRequest,
    responses(
        (status = 201, description = "The transcript, still empty.", body = TranscriptView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
        (status = 422, description = "The title is invalid, or the page is no session log.", body = ErrorEnvelope),
    ),
)]
pub async fn create_transcript(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiJson(request): ApiJson<CreateTranscriptRequest>,
) -> Result<Reply<TranscriptView>, ApiError> {
    let grant = grant(&auth)?;
    let id = Uuid::now_v7();
    let mut tx = begin_dm_write(&state, &auth).await?;
    let settings = settings(&mut tx, &request.title, request.page_id, request.language, false).await?;
    repo::insert(&mut tx, id, &settings, auth.user_id, state.clock.now_ms()).await?;
    tx.commit().await?;
    Ok(Reply::created(view(&state, &grant, id).await?))
}

/// One transcript, with what was said so far (DM only).
#[utoipa::path(
    get, path = "/transcripts/{id}", tag = "transcripts", operation_id = "getTranscript",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Transcript id")),
    responses(
        (status = 200, description = "The transcript, its recordings and their lines in the order they were said.", body = TranscriptView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
        (status = 404, description = "No such transcript.", body = ErrorEnvelope),
    ),
)]
pub async fn get_transcript(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Reply<TranscriptView>, ApiError> {
    let grant = grant(&auth)?;
    Ok(Reply::ok(view(&state, &grant, id).await?))
}

/// Changes a transcript's title, session log or language, or whether its recordings stay (DM only).
#[utoipa::path(
    put, path = "/transcripts/{id}", tag = "transcripts", operation_id = "updateTranscript",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Transcript id")),
    request_body = UpdateTranscriptRequest,
    responses(
        (status = 200, description = "The transcript.", body = TranscriptView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
        (status = 404, description = "No such transcript.", body = ErrorEnvelope),
        (status = 422, description = "The title is invalid, or the page is no session log.", body = ErrorEnvelope),
    ),
)]
pub async fn update_transcript(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(request): ApiJson<UpdateTranscriptRequest>,
) -> Result<Reply<TranscriptView>, ApiError> {
    let grant = grant(&auth)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let settings = settings(
        &mut tx,
        &request.title,
        request.page_id,
        request.language,
        request.keep_audio,
    )
    .await?;
    if !repo::update(&mut tx, id, &settings).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    Ok(Reply::ok(view(&state, &grant, id).await?))
}

/// Deletes a transcript with its recordings, and stops what is being transcribed (DM only).
#[utoipa::path(
    delete, path = "/transcripts/{id}", tag = "transcripts", operation_id = "deleteTranscript",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Transcript id")),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
        (status = 404, description = "No such transcript.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_transcript(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<NoContent, ApiError> {
    grant(&auth)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    let recordings = repo::recordings(&mut *tx, Some(id)).await?;
    if !repo::delete(&mut tx, id).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    forget_sound(
        &state,
        recordings.into_iter().map(|recording| recording.id).collect(),
    );
    Ok(NoContent::new())
}

/// Adds one player's recording and has it transcribed in the background. All recordings of a
/// session begin at the same moment. Send it with its Content-Length (DM only).
#[utoipa::path(
    post, path = "/transcripts/{id}/recordings", tag = "transcripts", operation_id = "addTranscriptRecording",
    security(("session" = [])),
    params(("id" = Uuid, Path, description = "Transcript id"), AddRecordingQuery),
    request_body(content = RecordingFile, content_type = "application/octet-stream"),
    responses(
        (status = 201, description = "The transcript with the new recording.", body = TranscriptView),
        (status = 400, description = "No Content-Length or speaker, or the upload broke off.", body = ErrorEnvelope),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
        (status = 404, description = "No such transcript.", body = ErrorEnvelope),
        (status = 409, description = "The transcript has as many recordings as it can.", body = ErrorEnvelope),
        (status = 413, description = "The recording is larger than the module takes.", body = ErrorEnvelope),
        (status = 422, description = "The name of who speaks is invalid, or the file is no recording.", body = ErrorEnvelope),
        (status = 503, description = "The module isn't there, or too many uploads run.", body = ErrorEnvelope),
        (status = 507, description = "Too little free disk space.", body = ErrorEnvelope),
    ),
)]
pub async fn add_recording(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(id): ApiPath<Uuid>,
    query: Result<Query<AddRecordingQuery>, QueryRejection>,
    request: Request,
) -> Result<Reply<TranscriptView>, ApiError> {
    let grant = grant(&auth)?;
    // Everything is checked before the body is read.
    let Query(query) = query.map_err(|_| ApiError::invalid_recording())?;
    let speaker = parse_speaker(&query.speaker).ok_or_else(ApiError::invalid_speaker)?;
    let length = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|&length| length > 0)
        .ok_or_else(ApiError::invalid_recording)?;
    find(&state, id).await?;
    if repo::recordings(&state.db.reader, Some(id)).await?.len() >= MAX_RECORDINGS {
        return Err(ApiError::too_many_recordings());
    }
    if !speech::installed(&state).await? {
        return Err(ApiError::speech_unavailable());
    }

    let recording = Uuid::now_v7();
    // Until it is stored here, only this tells it from one nobody knows.
    let _on_its_way = OnItsWay::new(&state.speech, recording);
    let stored = async {
        let taken = state
            .speech
            .upload(recording, length, request.into_body())
            .await?;
        // The DM may have lost the role, or the transcript may be gone, since the upload began.
        let mut tx = begin_dm_write(&state, &auth).await?;
        if repo::find(&mut *tx, id).await?.is_none() {
            return Err(ApiError::not_found());
        }
        if repo::recordings(&mut *tx, Some(id)).await?.len() >= MAX_RECORDINGS {
            return Err(ApiError::too_many_recordings());
        }
        let new = NewRecording {
            id: recording,
            transcript: id,
            speaker,
            file_name: file_name(&query.file_name),
            duration_ms: taken.duration_ms.filter(|&length| length >= 0),
        };
        repo::insert_recording(&mut tx, &new, state.clock.now_ms()).await?;
        tx.commit().await?;
        Ok(())
    }
    .await;
    if let Err(err) = stored {
        forget_sound(&state, vec![recording]);
        return Err(err);
    }
    tracing::info!(user = %auth.user_id, %recording, bytes = length, "a DM added a recording");
    state.speech.wake();
    Ok(Reply::created(view(&state, &grant, id).await?))
}

type RecordingPath = ApiPath<(Uuid, Uuid)>;

/// Changes who speaks in a recording (DM only).
#[utoipa::path(
    put, path = "/transcripts/{id}/recordings/{recordingId}", tag = "transcripts", operation_id = "updateTranscriptRecording",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Transcript id"),
        ("recordingId" = Uuid, Path, description = "Recording id"),
    ),
    request_body = UpdateRecordingRequest,
    responses(
        (status = 200, description = "The transcript.", body = TranscriptView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
        (status = 404, description = "No such recording.", body = ErrorEnvelope),
        (status = 422, description = "The name is invalid.", body = ErrorEnvelope),
    ),
)]
pub async fn update_recording(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath((id, recording)): RecordingPath,
    ApiJson(request): ApiJson<UpdateRecordingRequest>,
) -> Result<Reply<TranscriptView>, ApiError> {
    let grant = grant(&auth)?;
    let speaker = parse_speaker(&request.speaker).ok_or_else(ApiError::invalid_speaker)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    if !repo::set_speaker(&mut tx, id, recording, &speaker).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    Ok(Reply::ok(view(&state, &grant, id).await?))
}

/// Deletes a recording with its lines (DM only).
#[utoipa::path(
    delete, path = "/transcripts/{id}/recordings/{recordingId}", tag = "transcripts", operation_id = "deleteTranscriptRecording",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Transcript id"),
        ("recordingId" = Uuid, Path, description = "Recording id"),
    ),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
        (status = 404, description = "No such recording.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_recording(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath((id, recording)): RecordingPath,
) -> Result<NoContent, ApiError> {
    grant(&auth)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    if !repo::delete_recording(&mut tx, id, recording).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    forget_sound(&state, vec![recording]);
    Ok(NoContent::new())
}

/// Transcribes a recording again, in the transcript's language. Its lines are deleted, with what was
/// corrected in them (DM only).
#[utoipa::path(
    post, path = "/transcripts/{id}/recordings/{recordingId}/transcribe", tag = "transcripts", operation_id = "transcribeTranscriptRecording",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Transcript id"),
        ("recordingId" = Uuid, Path, description = "Recording id"),
    ),
    responses(
        (status = 200, description = "The transcript, with the recording queued.", body = TranscriptView),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
        (status = 404, description = "No such recording, or its sound is deleted.", body = ErrorEnvelope),
        (status = 409, description = "It is being transcribed already.", body = ErrorEnvelope),
        (status = 503, description = "The module isn't there.", body = ErrorEnvelope),
    ),
)]
pub async fn transcribe_recording(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath((id, recording)): RecordingPath,
) -> Result<Reply<TranscriptView>, ApiError> {
    let grant = grant(&auth)?;
    let check = |recordings: Vec<loreforge_domain::transcripts::RecordingRecord>| match recordings
        .into_iter()
        .find(|found| found.id == recording && found.has_audio)
    {
        None => Err(ApiError::not_found()),
        Some(found) if found.status.is_open() => Err(ApiError::transcription_running()),
        Some(_) => Ok(()),
    };
    check(repo::recordings(&state.db.reader, Some(id)).await?)?;
    if !speech::installed(&state).await? {
        return Err(ApiError::speech_unavailable());
    }
    // The background work asks for a transcript the service doesn't have.
    state
        .speech
        .forget_transcript(recording)
        .await
        .map_err(speech::client::Failure::into_api)?;
    let mut tx = begin_dm_write(&state, &auth).await?;
    check(repo::recordings(&mut *tx, Some(id)).await?)?;
    repo::requeue(&mut tx, recording).await?;
    tx.commit().await?;
    state.speech.wake();
    Ok(Reply::ok(view(&state, &grant, id).await?))
}

/// Plays a recording, or the part the `Range` header names (DM only).
#[utoipa::path(
    get, path = "/transcripts/{id}/recordings/{recordingId}/audio", tag = "transcripts", operation_id = "playTranscriptRecording",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Transcript id"),
        ("recordingId" = Uuid, Path, description = "Recording id"),
    ),
    responses(
        (status = 200, description = "The recording.", body = RecordingFile, content_type = "application/octet-stream"),
        (status = 206, description = "The part that was asked for.", body = RecordingFile, content_type = "application/octet-stream"),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
        (status = 404, description = "No such recording, or its sound is deleted.", body = ErrorEnvelope),
        (status = 416, description = "The recording has no such part.", body = ErrorEnvelope),
        (status = 503, description = "The module isn't there, or too many recordings are played.", body = ErrorEnvelope),
    ),
)]
pub async fn play_recording(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath((id, recording)): RecordingPath,
    headers: HeaderMap,
) -> Result<SpeechSound, ApiError> {
    let grant = grant(&auth)?;
    repo::recordings(&state.db.reader, Some(id))
        .await?
        .into_iter()
        .find(|found| found.id == recording && found.has_audio)
        .ok_or_else(ApiError::not_found)?;
    if !speech::installed(&state).await? {
        return Err(ApiError::speech_unavailable());
    }
    let sound = state
        .speech
        .sound(recording, headers.get(header::RANGE).cloned())
        .await?;
    Ok(SpeechSound::new(&grant, sound))
}

type LinePath = ApiPath<(Uuid, Uuid, i64)>;

async fn edit_line(
    state: &AppState,
    auth: &AuthSession,
    (id, recording, seq): (Uuid, Uuid, i64),
    text: Option<&str>,
) -> Result<NoContent, ApiError> {
    grant(auth)?;
    let mut tx = begin_dm_write(state, auth).await?;
    if !repo::edit_line(&mut tx, id, recording, seq, text).await? {
        return Err(ApiError::not_found());
    }
    tx.commit().await?;
    Ok(NoContent::new())
}

/// Corrects a line (DM only).
#[utoipa::path(
    put, path = "/transcripts/{id}/recordings/{recordingId}/lines/{seq}", tag = "transcripts", operation_id = "updateTranscriptLine",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Transcript id"),
        ("recordingId" = Uuid, Path, description = "Recording id"),
        ("seq" = i64, Path, description = "The line's number in its recording"),
    ),
    request_body = UpdateTranscriptLineRequest,
    responses(
        (status = 204, description = "Corrected."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
        (status = 404, description = "No such line.", body = ErrorEnvelope),
        (status = 422, description = "The text is empty or too long.", body = ErrorEnvelope),
    ),
)]
pub async fn update_transcript_line(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(line): LinePath,
    ApiJson(request): ApiJson<UpdateTranscriptLineRequest>,
) -> Result<NoContent, ApiError> {
    let text = parse_line(&request.text).ok_or_else(ApiError::invalid_line)?;
    edit_line(&state, &auth, line, Some(&text)).await
}

/// Deletes a line (DM only).
#[utoipa::path(
    delete, path = "/transcripts/{id}/recordings/{recordingId}/lines/{seq}", tag = "transcripts", operation_id = "deleteTranscriptLine",
    security(("session" = [])),
    params(
        ("id" = Uuid, Path, description = "Transcript id"),
        ("recordingId" = Uuid, Path, description = "Recording id"),
        ("seq" = i64, Path, description = "The line's number in its recording"),
    ),
    responses(
        (status = 204, description = "Deleted."),
        (status = 401, description = "Not signed in.", body = ErrorEnvelope),
        (status = 403, description = "Only DMs use transcripts.", body = ErrorEnvelope),
        (status = 404, description = "No such line.", body = ErrorEnvelope),
    ),
)]
pub async fn delete_transcript_line(
    State(state): State<AppState>,
    RequireDm(auth): RequireDm,
    ApiPath(line): LinePath,
) -> Result<NoContent, ApiError> {
    edit_line(&state, &auth, line, None).await
}
