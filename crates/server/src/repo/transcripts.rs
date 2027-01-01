//! Transcripts of sessions (ADR-164): the recordings a DM added and the lines the speech-to-text
//! module made of them. DM only: every DM sees every transcript, and nothing here is ever read for
//! a player.

use loreforge_domain::transcripts::{
    LineRecord, RecordingProblem, RecordingRecord, RecordingStatus, SpokenLanguage, TranscriptPageView,
    TranscriptRecord,
};
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use crate::http::ApiError;

struct TranscriptRow {
    id: Uuid,
    title: String,
    page_id: Option<Uuid>,
    page_title: Option<String>,
    language: String,
    keep_audio: bool,
    created_at: i64,
}

impl TranscriptRow {
    fn record(self) -> Result<TranscriptRecord, ApiError> {
        Ok(TranscriptRecord {
            id: self.id,
            title: self.title,
            page: self
                .page_id
                .zip(self.page_title)
                .map(|(id, title)| TranscriptPageView { id, title }),
            language: SpokenLanguage::parse(&self.language)
                .ok_or_else(|| ApiError::internal("transcript in an unknown language"))?,
            keep_audio: self.keep_audio,
            created_at: self.created_at,
        })
    }
}

struct RecordingRow {
    id: Uuid,
    transcript_id: Uuid,
    speaker: String,
    file_name: String,
    status: String,
    problem: Option<String>,
    position_ms: i64,
    duration_ms: Option<i64>,
    has_audio: bool,
    finished_at: Option<i64>,
}

impl RecordingRow {
    fn record(self) -> Result<RecordingRecord, ApiError> {
        Ok(RecordingRecord {
            id: self.id,
            transcript: self.transcript_id,
            speaker: self.speaker,
            file_name: self.file_name,
            status: RecordingStatus::parse(&self.status)
                .ok_or_else(|| ApiError::internal("recording with an unknown status"))?,
            problem: self
                .problem
                .map(|problem| {
                    RecordingProblem::parse(&problem)
                        .ok_or_else(|| ApiError::internal("recording with an unknown problem"))
                })
                .transpose()?,
            position_ms: self.position_ms,
            duration_ms: self.duration_ms,
            has_audio: self.has_audio,
            finished_at: self.finished_at,
        })
    }
}

fn records(rows: Vec<RecordingRow>) -> Result<Vec<RecordingRecord>, ApiError> {
    rows.into_iter().map(RecordingRow::record).collect()
}

/// Every transcript, newest first, or the one with this `id`.
async fn select(exec: impl SqliteExecutor<'_>, id: Option<Uuid>) -> Result<Vec<TranscriptRecord>, ApiError> {
    sqlx::query_as!(
        TranscriptRow,
        r#"SELECT t.id AS "id: Uuid", t.title, p.id AS "page_id?: Uuid", p.title AS "page_title?",
                  t.language, t.keep_audio AS "keep_audio: bool", t.created_at
           FROM transcripts t
           LEFT JOIN pages p ON p.id = t.page_id AND p.deleted_at IS NULL
           WHERE ?1 IS NULL OR t.id = ?1
           ORDER BY t.created_at DESC, t.id DESC"#,
        id
    )
    .fetch_all(exec)
    .await?
    .into_iter()
    .map(TranscriptRow::record)
    .collect()
}

pub async fn list(exec: impl SqliteExecutor<'_>) -> Result<Vec<TranscriptRecord>, ApiError> {
    select(exec, None).await
}

pub async fn find(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<TranscriptRecord>, ApiError> {
    Ok(select(exec, Some(id)).await?.pop())
}

/// The recordings of every transcript, or of the one with this id, in the order they were added.
pub async fn recordings(
    exec: impl SqliteExecutor<'_>,
    transcript: Option<Uuid>,
) -> Result<Vec<RecordingRecord>, ApiError> {
    records(
        sqlx::query_as!(
            RecordingRow,
            r#"SELECT id AS "id: Uuid", transcript_id AS "transcript_id: Uuid", speaker, file_name,
                      status, problem, position_ms, duration_ms, has_audio AS "has_audio: bool",
                      finished_at
               FROM transcript_recordings
               WHERE ?1 IS NULL OR transcript_id = ?1
               ORDER BY added_at, id"#,
            transcript
        )
        .fetch_all(exec)
        .await?,
    )
}

/// The recordings that aren't transcribed yet, in the order they were added, each with the language
/// of its session.
pub async fn open(exec: impl SqliteExecutor<'_>) -> Result<Vec<(Uuid, SpokenLanguage)>, ApiError> {
    sqlx::query!(
        r#"SELECT r.id AS "id: Uuid", t.language
           FROM transcript_recordings r JOIN transcripts t ON t.id = r.transcript_id
           WHERE r.status IN ('queued', 'running')
           ORDER BY r.added_at, r.id"#
    )
    .fetch_all(exec)
    .await?
    .into_iter()
    .map(|row| {
        SpokenLanguage::parse(&row.language)
            .map(|language| (row.id, language))
            .ok_or_else(|| ApiError::internal("transcript in an unknown language"))
    })
    .collect()
}

/// A transcript's lines, in no order that matters.
pub async fn lines(exec: impl SqliteExecutor<'_>, transcript: Uuid) -> Result<Vec<LineRecord>, sqlx::Error> {
    sqlx::query_as!(
        LineRecord,
        r#"SELECT l.recording_id AS "recording: Uuid", l.seq, l.start_ms, l.end_ms, l.text,
                  l.edited AS "edited: bool"
           FROM transcript_lines l JOIN transcript_recordings r ON r.id = l.recording_id
           WHERE r.transcript_id = ?"#,
        transcript
    )
    .fetch_all(exec)
    .await
}

/// Whether `page` is a session log outside the trash.
pub async fn is_session_log(exec: impl SqliteExecutor<'_>, page: Uuid) -> Result<bool, sqlx::Error> {
    let kind = loreforge_domain::pages::PageKind::SessionLog.as_str();
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM pages WHERE id = ? AND kind = ? AND deleted_at IS NULL)
           AS "found!: bool""#,
        page,
        kind
    )
    .fetch_one(exec)
    .await
}

// ---- writes ------------------------------------------------------------------------------------

/// What a DM sets of a transcript.
#[derive(Debug)]
pub struct Settings {
    pub title: String,
    pub page: Option<Uuid>,
    pub language: SpokenLanguage,
    pub keep_audio: bool,
}

pub async fn insert(
    conn: &mut SqliteConnection,
    id: Uuid,
    settings: &Settings,
    user: Uuid,
    now: i64,
) -> Result<(), sqlx::Error> {
    let language = settings.language.as_str();
    sqlx::query!(
        "INSERT INTO transcripts (id, title, page_id, language, keep_audio, created_by, created_at)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        id,
        settings.title,
        settings.page,
        language,
        settings.keep_audio,
        user,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Returns whether there is such a transcript.
pub async fn update(conn: &mut SqliteConnection, id: Uuid, settings: &Settings) -> Result<bool, sqlx::Error> {
    let language = settings.language.as_str();
    let done = sqlx::query!(
        "UPDATE transcripts SET title = ?, page_id = ?, language = ?, keep_audio = ? WHERE id = ?",
        settings.title,
        settings.page,
        language,
        settings.keep_audio,
        id
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

pub async fn delete(conn: &mut SqliteConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!("DELETE FROM transcripts WHERE id = ?", id)
        .execute(conn)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// A recording the module has just taken.
#[derive(Debug)]
pub struct NewRecording {
    pub id: Uuid,
    pub transcript: Uuid,
    pub speaker: String,
    pub file_name: String,
    pub duration_ms: Option<i64>,
}

pub async fn insert_recording(
    conn: &mut SqliteConnection,
    new: &NewRecording,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO transcript_recordings
             (id, transcript_id, speaker, file_name, status, duration_ms, added_at)
         VALUES (?, ?, ?, ?, 'queued', ?, ?)",
        new.id,
        new.transcript,
        new.speaker,
        new.file_name,
        new.duration_ms,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn set_speaker(
    conn: &mut SqliteConnection,
    transcript: Uuid,
    id: Uuid,
    speaker: &str,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "UPDATE transcript_recordings SET speaker = ? WHERE id = ? AND transcript_id = ?",
        speaker,
        id,
        transcript
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

pub async fn delete_recording(
    conn: &mut SqliteConnection,
    transcript: Uuid,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "DELETE FROM transcript_recordings WHERE id = ? AND transcript_id = ?",
        id,
        transcript
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Transcribes a recording again: its lines go, with what a DM corrected in them.
pub async fn requeue(conn: &mut SqliteConnection, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!("DELETE FROM transcript_lines WHERE recording_id = ?", id)
        .execute(&mut *conn)
        .await?;
    sqlx::query!(
        "UPDATE transcript_recordings
         SET status = 'queued', problem = NULL, position_ms = 0, finished_at = NULL WHERE id = ?",
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// How far an unfinished recording is.
pub async fn progress(
    conn: &mut SqliteConnection,
    id: Uuid,
    status: RecordingStatus,
    position_ms: i64,
) -> Result<(), sqlx::Error> {
    let status = status.as_str();
    sqlx::query!(
        "UPDATE transcript_recordings SET status = ?, position_ms = ?
         WHERE id = ? AND status IN ('queued', 'running')",
        status,
        position_ms,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Ends an unfinished recording with its lines, or with the reason there are none. Nothing happens
/// if a DM deleted it meanwhile.
pub async fn finish(
    conn: &mut SqliteConnection,
    id: Uuid,
    outcome: Result<(&[LineRecord], i64), RecordingProblem>,
    now: i64,
) -> Result<(), sqlx::Error> {
    let (status, problem, length) = match &outcome {
        Ok((_, length)) => (RecordingStatus::Done.as_str(), None, Some(*length)),
        Err(problem) => (RecordingStatus::Failed.as_str(), Some(problem.as_str()), None),
    };
    let gone = outcome == Err(RecordingProblem::Gone);
    let done = sqlx::query!(
        "UPDATE transcript_recordings
         SET status = ?1, problem = ?2, position_ms = coalesce(?3, position_ms),
             duration_ms = coalesce(?3, duration_ms), finished_at = ?4,
             has_audio = CASE WHEN ?5 THEN 0 ELSE has_audio END
         WHERE id = ?6 AND status IN ('queued', 'running')",
        status,
        problem,
        length,
        now,
        gone,
        id
    )
    .execute(&mut *conn)
    .await?;
    if let (Ok((lines, _)), 1..) = (outcome, done.rows_affected()) {
        for line in lines {
            sqlx::query!(
                "INSERT INTO transcript_lines (recording_id, seq, start_ms, end_ms, text)
                 VALUES (?, ?, ?, ?, ?)",
                id,
                line.seq,
                line.start_ms,
                line.end_ms,
                line.text
            )
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(())
}

/// The module no longer has the sound of this recording.
pub async fn forget_audio(conn: &mut SqliteConnection, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!("UPDATE transcript_recordings SET has_audio = 0 WHERE id = ?", id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Corrects a line, or deletes it with `None`. Returns whether there is such a line.
pub async fn edit_line(
    conn: &mut SqliteConnection,
    transcript: Uuid,
    recording: Uuid,
    seq: i64,
    text: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let done = match text {
        Some(text) => {
            sqlx::query!(
                "UPDATE transcript_lines SET text = ?1, edited = 1
                 WHERE recording_id = ?2 AND seq = ?3 AND EXISTS
                     (SELECT 1 FROM transcript_recordings WHERE id = ?2 AND transcript_id = ?4)",
                text,
                recording,
                seq,
                transcript
            )
            .execute(conn)
            .await?
        }
        None => {
            sqlx::query!(
                "DELETE FROM transcript_lines
                 WHERE recording_id = ?1 AND seq = ?2 AND EXISTS
                     (SELECT 1 FROM transcript_recordings WHERE id = ?1 AND transcript_id = ?3)",
                recording,
                seq,
                transcript
            )
            .execute(conn)
            .await?
        }
    };
    Ok(done.rows_affected() > 0)
}
