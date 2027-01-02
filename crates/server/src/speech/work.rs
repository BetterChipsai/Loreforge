//! The background work of speech to text. One task:
//!
//! - **While a recording isn't transcribed,** it asks the service every [`POLL`] how far it is, has
//!   it transcribed if the service doesn't know of it (the first time, or after a reinstall), and
//!   stores the lines at the end. Everything it needs is in the database, so it goes on after a
//!   restart of either side.
//! - **Every hour** ([`tidy`]) it deletes the sound whose time is up, and recordings at the service
//!   that Loreforge no longer knows: of deleted transcripts, or of uploads that were cut off.
//!
//! The service and the Assistant's model share a GPU, and the model stays loaded for half an hour
//! after an answer. So the model makes room before a transcription starts.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use loreforge_domain::transcripts::{RecordingProblem, RecordingStatus, SpokenLanguage, audio_until, heard};
use uuid::Uuid;

use super::client::{self, Failure};
use super::installed;
use crate::app::AppState;
use crate::http::ApiError;
use crate::repo::transcripts as repo;

/// How often it asks while something is being transcribed.
pub const POLL: Duration = Duration::from_secs(3);
/// How often it looks without being told, such as for a module that is installed again.
const IDLE: Duration = Duration::from_secs(60);
const TIDY: Duration = Duration::from_secs(60 * 60);

/// Starts the work; it stops with the server.
pub fn start(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        let mut retried = HashSet::new();
        let mut tidied: Option<Instant> = None;
        let mut wait = Duration::ZERO;
        loop {
            tokio::select! {
                () = state.shutdown.cancelled() => break,
                () = state.speech.woken() => {}
                () = tokio::time::sleep(wait) => {}
            }
            wait = IDLE;
            match installed(&state).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) => {
                    tracing::warn!(error = %err, "could not look at the modules");
                    continue;
                }
            }
            match pass(&state, &mut retried).await {
                Ok(true) => wait = state.speech.poll(),
                Ok(false) => retried.clear(),
                Err(Stopped::Service(err)) => tracing::debug!(error = %err, "speech to text has to wait"),
                Err(Stopped::Database(err)) => {
                    tracing::warn!(code = err.code(), "could not store a transcript");
                }
            }
            if tidied.is_none_or(|at| at.elapsed() >= TIDY) {
                match tidy(&state).await {
                    Ok(()) => tidied = Some(Instant::now()),
                    Err(Stopped::Service(err)) => tracing::debug!(error = %err, "recordings can't be tidied"),
                    Err(Stopped::Database(err)) => {
                        tracing::warn!(code = err.code(), "could not tidy the recordings");
                    }
                }
            }
        }
    });
}

/// Why a round ended early. The next one tries again.
#[derive(Debug)]
pub enum Stopped {
    Service(Failure),
    Database(ApiError),
}

impl From<Failure> for Stopped {
    fn from(err: Failure) -> Self {
        Self::Service(err)
    }
}

impl From<ApiError> for Stopped {
    fn from(err: ApiError) -> Self {
        Self::Database(err)
    }
}

impl From<sqlx::Error> for Stopped {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.into())
    }
}

/// One look at every recording that isn't transcribed yet. Returns whether there is still one.
/// `retried` are those that got a second try after the GPU was full.
async fn pass(state: &AppState, retried: &mut HashSet<Uuid>) -> Result<bool, Stopped> {
    let mut open = false;
    for (id, language) in repo::open(&state.db.reader).await? {
        match look(state, retried, id, language).await {
            Ok(ended) => open |= !ended,
            // About this recording alone: the others go on.
            Err(Stopped::Service(err @ (Failure::Refused { .. } | Failure::Malformed(_)))) => {
                tracing::warn!(recording = %id, error = %err, "a recording has to wait");
                open = true;
            }
            Err(err) => return Err(err),
        }
    }
    Ok(open)
}

/// Brings one recording up to date. Returns whether it has ended.
async fn look(
    state: &AppState,
    retried: &mut HashSet<Uuid>,
    id: Uuid,
    language: SpokenLanguage,
) -> Result<bool, Stopped> {
    let found = match state.speech.transcript(id).await {
        Ok(found) => found,
        Err(err) if err.is_missing() => {
            make_room(state).await;
            return match state.speech.transcribe(id, language).await {
                Ok(()) => Ok(false),
                Err(err) if err.is_missing() => {
                    finish(state, id, Err(RecordingProblem::Gone)).await?;
                    Ok(true)
                }
                Err(err) => Err(err.into()),
            };
        }
        Err(err) => return Err(err.into()),
    };
    match found.status.as_str() {
        "queued" | "running" => {
            let status = match found.status.as_str() {
                "running" => RecordingStatus::Running,
                _ => RecordingStatus::Queued,
            };
            let mut tx = state.db.write().await?;
            repo::progress(&mut tx, id, status, found.position_ms.max(0)).await?;
            tx.commit().await?;
            Ok(false)
        }
        "done" => {
            finish(state, id, Ok(&found)).await?;
            Ok(true)
        }
        "failed" => {
            let problem = match found.error.as_deref() {
                Some("gpu_memory") if retried.insert(id) => {
                    make_room(state).await;
                    state.speech.transcribe(id, language).await?;
                    return Ok(false);
                }
                Some("gpu_memory") => RecordingProblem::GpuMemory,
                Some("unreadable") => RecordingProblem::Unreadable,
                _ => RecordingProblem::Internal,
            };
            finish(state, id, Err(problem)).await?;
            Ok(true)
        }
        other => Err(Failure::Malformed(format!("a transcript is {other:?}")).into()),
    }
}

async fn finish(
    state: &AppState,
    id: Uuid,
    outcome: Result<&client::Transcript, RecordingProblem>,
) -> Result<(), ApiError> {
    let lines: Vec<_> = outcome
        .into_iter()
        .flat_map(|found| &found.lines)
        .zip(0..)
        .filter_map(|(line, seq)| heard(id, seq, line.start_ms, line.end_ms, &line.text))
        .collect();
    let mut tx = state.db.write().await?;
    let outcome = outcome.map(|found| (lines.as_slice(), found.position_ms.max(0)));
    repo::finish(&mut tx, id, outcome, state.clock.now_ms()).await?;
    tx.commit().await?;
    // No word of it: who said what is for DMs, not for the log.
    match outcome {
        Ok((lines, _)) => tracing::info!(recording = %id, lines = lines.len(), "a recording was transcribed"),
        Err(problem) => {
            tracing::warn!(recording = %id, problem = problem.as_str(), "a recording can't be transcribed");
        }
    }
    Ok(())
}

/// Asks the module manager's model server to take the Assistant's model off the GPU. It waits for a
/// running answer, and loads the model again for the next one. A server the host named, or one on
/// another computer, is left alone.
async fn make_room(state: &AppState) {
    match crate::chat::module::load_inputs(state).await {
        Ok(inputs) if inputs.managed => {
            crate::chat::ollama::unload_model(&inputs.managed_url, &inputs.tuning_now().model).await;
        }
        Ok(_) => {}
        Err(err) => tracing::warn!(error = %err, "could not look at the Assistant's model"),
    }
}

/// Deletes the sound whose time is up, and what the service has that Loreforge doesn't know.
pub async fn tidy(state: &AppState) -> Result<(), Stopped> {
    // In this order: an upload that ends in between is on its way or already stored.
    let there: HashSet<String> = state
        .speech
        .recordings()
        .await?
        .into_iter()
        .map(|recording| recording.id)
        .collect();
    let on_its_way: HashSet<String> = state
        .speech
        .on_its_way()
        .iter()
        .copied()
        .map(client::name)
        .collect();
    let transcripts: HashMap<_, _> = repo::list(&state.db.reader)
        .await?
        .into_iter()
        .map(|transcript| (transcript.id, transcript))
        .collect();
    let now = state.clock.now_ms();
    let mut known = HashSet::new();
    for recording in repo::recordings(&state.db.reader, None).await? {
        let name = client::name(recording.id);
        let due = transcripts
            .get(&recording.transcript)
            .and_then(|transcript| audio_until(transcript, &recording))
            .is_some_and(|until| until <= now);
        let is_there = there.contains(&name);
        if due && is_there {
            state.speech.delete(recording.id).await?;
            tracing::info!(recording = %recording.id, "deleted the sound of a recording whose time was up");
        }
        if recording.has_audio && !recording.status.is_open() && (due || !is_there) {
            let mut tx = state.db.write().await?;
            repo::forget_audio(&mut tx, recording.id).await?;
            tx.commit().await?;
        }
        known.insert(name);
    }
    for name in there {
        if known.contains(&name) || on_its_way.contains(&name) {
            continue;
        }
        if let Ok(id) = Uuid::parse_str(&name) {
            state.speech.delete(id).await?;
            tracing::info!(recording = %id, "deleted a recording no transcript has");
        }
    }
    Ok(())
}
