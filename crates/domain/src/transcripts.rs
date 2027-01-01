//! Transcripts of sessions (ADR-164): a DM adds the recordings of a session, one for each player,
//! and the speech-to-text module writes down what was said. Loreforge puts the lines of all players
//! together by their times.
//!
//! Only DMs see that transcripts exist, and only in their own view: a recording holds secrets, side
//! talk and real names. This module holds the pure parts: the grant, the views, the checks of what a
//! DM types, and the order of the lines. The server passes the recordings on and stores the lines.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::accounts::NotPermitted;
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// The longest title, in characters.
pub const MAX_TITLE_CHARS: usize = 200;
/// The longest name of who speaks, in characters.
pub const MAX_SPEAKER_CHARS: usize = 80;
/// The longest line, in characters. The module's own lines are shorter.
pub const MAX_LINE_CHARS: usize = 2_000;
/// The longest file name kept, in characters.
pub const MAX_FILE_NAME_CHARS: usize = 200;
/// The most recordings of one session.
pub const MAX_RECORDINGS: usize = 16;
/// How long a recording stays after it was transcribed, unless a DM keeps it.
pub const KEEP_AUDIO_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Proof that the viewer may add and read transcripts: a DM in their own view.
#[derive(Debug)]
pub struct TranscriptsGrant {
    _private: (),
}

/// Issues a [`TranscriptsGrant`] to a DM. The server resolves a DM viewing as a player to that
/// player, so view-as never gets one.
pub fn authorize_transcripts(viewer: &Viewer) -> Result<TranscriptsGrant, NotPermitted> {
    viewer.require_dm().map(|()| TranscriptsGrant { _private: () })
}

/// The language a session is held in. The module's model knows more; these are tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum SpokenLanguage {
    De,
    En,
}

impl SpokenLanguage {
    pub const ALL: [Self; 2] = [Self::De, Self::En];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::De => "de",
            Self::En => "en",
        }
    }

    pub fn parse(stored: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|language| language.as_str() == stored)
    }
}

/// How far a recording is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RecordingStatus {
    /// It waits for its turn, or for the module to answer.
    Queued,
    Running,
    Done,
    Failed,
}

impl RecordingStatus {
    pub const ALL: [Self; 4] = [Self::Queued, Self::Running, Self::Done, Self::Failed];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    pub fn parse(stored: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.as_str() == stored)
    }

    pub const fn is_open(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

/// Why a recording has no lines: a fixed code, never text from the module.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RecordingProblem {
    /// The file can't be read, or holds no sound.
    Unreadable,
    /// The GPU hasn't enough free memory, even after the Assistant's model made room.
    GpuMemory,
    /// The module no longer has the recording, such as after an uninstall.
    Gone,
    /// The module failed. Its log says why.
    Internal,
}

impl RecordingProblem {
    pub const ALL: [Self; 4] = [Self::Unreadable, Self::GpuMemory, Self::Gone, Self::Internal];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unreadable => "unreadable",
            Self::GpuMemory => "gpu_memory",
            Self::Gone => "gone",
            Self::Internal => "internal",
        }
    }

    pub fn parse(stored: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|problem| problem.as_str() == stored)
    }
}

/// The session log a transcript belongs to, while it isn't in the trash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TranscriptPageView {
    pub id: Uuid,
    pub title: String,
}

// ---- records -----------------------------------------------------------------------------------

/// A transcript as stored.
#[derive(Debug, Clone)]
pub struct TranscriptRecord {
    pub id: Uuid,
    pub title: String,
    pub page: Option<TranscriptPageView>,
    pub language: SpokenLanguage,
    pub keep_audio: bool,
    pub created_at: i64,
}

/// One player's recording as stored.
#[derive(Debug, Clone)]
pub struct RecordingRecord {
    pub id: Uuid,
    pub transcript: Uuid,
    pub speaker: String,
    pub file_name: String,
    pub status: RecordingStatus,
    pub problem: Option<RecordingProblem>,
    pub position_ms: i64,
    pub duration_ms: Option<i64>,
    /// Whether the module still has the sound.
    pub has_audio: bool,
    pub finished_at: Option<i64>,
}

/// A line as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineRecord {
    pub recording: Uuid,
    pub seq: i64,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    pub edited: bool,
}

/// What the server knows about the module.
#[derive(Debug, Clone, Copy, Default)]
pub struct ModuleFacts {
    pub installed: bool,
    pub reachable: bool,
    pub ready: bool,
    pub gpu: Option<bool>,
    pub max_upload_bytes: u64,
}

// ---- views -------------------------------------------------------------------------------------

/// Whether recordings can be added now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum SpeechModuleState {
    /// The module isn't installed. Transcripts that exist can still be read.
    NotInstalled,
    /// It is installed but doesn't answer, or its model isn't there.
    Unavailable,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SpeechModuleView {
    pub state: SpeechModuleState,
    /// Whether it runs on a GPU; none until it has looked.
    pub gpu: Option<bool>,
    /// The largest recording it takes, in bytes.
    pub max_upload_bytes: u64,
}

/// How far a whole transcript is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum TranscriptStatus {
    /// It has no recording yet.
    Empty,
    Working,
    Done,
    /// Every recording has ended, and at least one failed.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSummaryView {
    pub id: Uuid,
    pub title: String,
    /// The session log it belongs to.
    pub page: Option<TranscriptPageView>,
    pub language: SpokenLanguage,
    /// Whether the recordings stay after they were transcribed.
    pub keep_audio: bool,
    pub created_at: i64,
    pub status: TranscriptStatus,
    /// How long the session is: its longest recording.
    pub duration_ms: Option<i64>,
    pub recordings: Vec<TranscriptRecordingView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TranscriptRecordingView {
    pub id: Uuid,
    /// Who speaks in it.
    pub speaker: String,
    pub file_name: String,
    pub status: RecordingStatus,
    pub problem: Option<RecordingProblem>,
    /// How far the transcription has come.
    pub position_ms: i64,
    pub duration_ms: Option<i64>,
    /// Whether it can be played.
    pub has_audio: bool,
    /// When its sound is deleted; none while it is being transcribed, or when a DM keeps it.
    pub audio_until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TranscriptLineView {
    pub recording_id: Uuid,
    /// The line's number in its recording.
    pub seq: i64,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
    /// Whether a DM corrected it.
    pub edited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TranscriptView {
    #[serde(flatten)]
    pub transcript: TranscriptSummaryView,
    /// What was said, by all players, in the order it was said.
    pub lines: Vec<TranscriptLineView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TranscriptsView {
    pub module: SpeechModuleView,
    /// Newest first.
    pub transcripts: Vec<TranscriptSummaryView>,
}

fn status(recordings: &[RecordingRecord]) -> TranscriptStatus {
    if recordings.is_empty() {
        TranscriptStatus::Empty
    } else if recordings.iter().any(|recording| recording.status.is_open()) {
        TranscriptStatus::Working
    } else if recordings
        .iter()
        .any(|recording| recording.status == RecordingStatus::Failed)
    {
        TranscriptStatus::Failed
    } else {
        TranscriptStatus::Done
    }
}

/// When a recording's sound is to be deleted.
pub fn audio_until(transcript: &TranscriptRecord, recording: &RecordingRecord) -> Option<i64> {
    if transcript.keep_audio || !recording.has_audio || recording.status.is_open() {
        return None;
    }
    recording
        .finished_at
        .map(|finished| finished.saturating_add(KEEP_AUDIO_MS))
}

fn summary(record: &TranscriptRecord, recordings: &[RecordingRecord]) -> TranscriptSummaryView {
    TranscriptSummaryView {
        id: record.id,
        title: record.title.clone(),
        page: record.page.clone(),
        language: record.language,
        keep_audio: record.keep_audio,
        created_at: record.created_at,
        status: status(recordings),
        duration_ms: recordings
            .iter()
            .filter_map(|recording| recording.duration_ms)
            .max(),
        recordings: recordings
            .iter()
            .map(|recording| TranscriptRecordingView {
                id: recording.id,
                speaker: recording.speaker.clone(),
                file_name: recording.file_name.clone(),
                status: recording.status,
                problem: recording.problem,
                position_ms: recording.position_ms,
                duration_ms: recording.duration_ms,
                has_audio: recording.has_audio,
                audio_until: audio_until(record, recording),
            })
            .collect(),
    }
}

/// The module's state and every transcript, for the DM holding the grant.
pub fn project_transcripts(
    _grant: &TranscriptsGrant,
    module: ModuleFacts,
    transcripts: &[(TranscriptRecord, Vec<RecordingRecord>)],
) -> Projected<TranscriptsView> {
    let state = match (module.installed, module.reachable && module.ready) {
        (false, _) => SpeechModuleState::NotInstalled,
        (true, false) => SpeechModuleState::Unavailable,
        (true, true) => SpeechModuleState::Ready,
    };
    Projected::new(TranscriptsView {
        module: SpeechModuleView {
            state,
            gpu: module.gpu.filter(|_| state == SpeechModuleState::Ready),
            max_upload_bytes: module.max_upload_bytes,
        },
        transcripts: transcripts
            .iter()
            .map(|(record, recordings)| summary(record, recordings))
            .collect(),
    })
}

/// One transcript with its lines. Players who speak at the same time keep the order of their
/// recordings.
pub fn project_transcript(
    _grant: &TranscriptsGrant,
    record: &TranscriptRecord,
    recordings: &[RecordingRecord],
    mut lines: Vec<LineRecord>,
) -> Projected<TranscriptView> {
    let place = |id: Uuid| recordings.iter().position(|recording| recording.id == id);
    lines.retain(|line| place(line.recording).is_some());
    lines.sort_by_key(|line| (line.start_ms, place(line.recording), line.seq));
    Projected::new(TranscriptView {
        transcript: summary(record, recordings),
        lines: lines
            .into_iter()
            .map(|line| TranscriptLineView {
                recording_id: line.recording,
                seq: line.seq,
                start_ms: line.start_ms,
                end_ms: line.end_ms,
                text: line.text,
                edited: line.edited,
            })
            .collect(),
    })
}

// ---- what a DM types, and what the module answers ----------------------------------------------

/// `raw` on one line, without control characters.
fn one_line(raw: &str) -> String {
    raw.split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn within(raw: &str, most: usize) -> Option<String> {
    let text = one_line(raw);
    (!text.is_empty() && text.chars().count() <= most).then_some(text)
}

/// A title of 1 to [`MAX_TITLE_CHARS`] characters.
pub fn parse_title(raw: &str) -> Option<String> {
    within(raw, MAX_TITLE_CHARS)
}

/// Who speaks: 1 to [`MAX_SPEAKER_CHARS`] characters.
pub fn parse_speaker(raw: &str) -> Option<String> {
    within(raw, MAX_SPEAKER_CHARS)
}

/// A corrected line: 1 to [`MAX_LINE_CHARS`] characters.
pub fn parse_line(raw: &str) -> Option<String> {
    within(raw, MAX_LINE_CHARS)
}

/// The name of an uploaded file, only to recognize it by: without its folders, and cut.
pub fn file_name(raw: &str) -> String {
    let name = raw.rsplit(['/', '\\']).next().unwrap_or_default();
    one_line(name).chars().take(MAX_FILE_NAME_CHARS).collect()
}

/// A line of the module's answer, or nothing if it says nothing. Times out of order are put right.
pub fn heard(recording: Uuid, seq: i64, start_ms: i64, end_ms: i64, text: &str) -> Option<LineRecord> {
    let text: String = one_line(text).chars().take(MAX_LINE_CHARS).collect();
    let start_ms = start_ms.max(0);
    (!text.is_empty()).then(|| LineRecord {
        recording,
        seq,
        start_ms,
        end_ms: end_ms.max(start_ms),
        text,
        edited: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::Role;

    fn grant() -> TranscriptsGrant {
        TranscriptsGrant { _private: () }
    }

    fn transcript(keep_audio: bool) -> TranscriptRecord {
        TranscriptRecord {
            id: Uuid::from_u128(1),
            title: "Session 4".to_owned(),
            page: None,
            language: SpokenLanguage::De,
            keep_audio,
            created_at: 5,
        }
    }

    fn recording(id: u128, status: RecordingStatus) -> RecordingRecord {
        RecordingRecord {
            id: Uuid::from_u128(id),
            transcript: Uuid::from_u128(1),
            speaker: format!("Player {id}"),
            file_name: "a.ogg".to_owned(),
            status,
            problem: None,
            position_ms: 0,
            duration_ms: Some(1_000 * id as i64),
            has_audio: true,
            finished_at: (!status.is_open()).then_some(100),
        }
    }

    fn line(recording: u128, seq: i64, start_ms: i64) -> LineRecord {
        heard(
            Uuid::from_u128(recording),
            seq,
            start_ms,
            start_ms + 10,
            &format!("{recording}/{seq}"),
        )
        .expect("a line")
    }

    #[test]
    fn only_a_dm_gets_the_grant() {
        assert!(authorize_transcripts(&Viewer::new(Uuid::from_u128(1), Role::Dm)).is_ok());
        assert!(authorize_transcripts(&Viewer::new(Uuid::from_u128(2), Role::Player)).is_err());
    }

    #[test]
    fn lines_of_all_players_stand_in_the_order_they_were_said() {
        let recordings = [
            recording(8, RecordingStatus::Done),
            recording(7, RecordingStatus::Done),
        ];
        let lines = vec![
            line(7, 0, 50),
            line(7, 1, 300),
            line(8, 0, 50),
            line(8, 1, 200),
            line(9, 0, 1),
        ];
        let view = project_transcript(&grant(), &transcript(false), &recordings, lines).into_inner();
        let order: Vec<&str> = view.lines.iter().map(|line| line.text.as_str()).collect();
        // Two at the same time: in the order of the recordings. A line of no recording is dropped.
        assert_eq!(order, ["8/0", "7/0", "8/1", "7/1"]);
        assert_eq!(view.transcript.duration_ms, Some(8_000));
    }

    #[test]
    fn a_transcript_is_done_when_every_recording_is() {
        use RecordingStatus::{Done, Failed, Queued, Running};
        for (recordings, expected) in [
            (vec![], TranscriptStatus::Empty),
            (vec![Done, Queued], TranscriptStatus::Working),
            (vec![Failed, Running], TranscriptStatus::Working),
            (vec![Done, Failed], TranscriptStatus::Failed),
            (vec![Done, Done], TranscriptStatus::Done),
        ] {
            let recordings: Vec<_> = recordings.into_iter().map(|s| recording(2, s)).collect();
            assert_eq!(status(&recordings), expected, "{recordings:?}");
        }
    }

    #[test]
    fn sound_goes_a_week_after_its_transcript_unless_it_is_kept() {
        let done = recording(2, RecordingStatus::Done);
        assert_eq!(audio_until(&transcript(false), &done), Some(100 + KEEP_AUDIO_MS));
        assert_eq!(audio_until(&transcript(true), &done), None);
        let running = recording(2, RecordingStatus::Running);
        assert_eq!(audio_until(&transcript(false), &running), None);
        let gone = RecordingRecord {
            has_audio: false,
            ..done
        };
        assert_eq!(audio_until(&transcript(false), &gone), None);
    }

    #[test]
    fn the_module_s_state_needs_all_three() {
        let state = |installed, reachable, ready| {
            let facts = ModuleFacts {
                installed,
                reachable,
                ready,
                gpu: Some(true),
                max_upload_bytes: 1,
            };
            let view = project_transcripts(&grant(), facts, &[]).into_inner();
            (view.module.state, view.module.gpu)
        };
        assert_eq!(state(true, true, true), (SpeechModuleState::Ready, Some(true)));
        assert_eq!(state(true, true, false), (SpeechModuleState::Unavailable, None));
        assert_eq!(state(true, false, true), (SpeechModuleState::Unavailable, None));
        assert_eq!(state(false, true, true), (SpeechModuleState::NotInstalled, None));
    }

    #[test]
    fn typed_text_is_one_line_within_its_limit() {
        assert_eq!(parse_title("  Session\n 4\u{0} ").as_deref(), Some("Session 4"));
        assert_eq!(parse_title(" \n "), None);
        assert_eq!(parse_speaker(&"ä".repeat(MAX_SPEAKER_CHARS + 1)), None);
        assert!(parse_line(&"ä".repeat(MAX_LINE_CHARS)).is_some());
        assert_eq!(file_name("C:\\Aufnahmen\\mira\t1.flac"), "mira 1.flac");
        assert_eq!(file_name("../../etc/passwd"), "passwd");
        assert_eq!(file_name(""), "");
    }

    #[test]
    fn heard_lines_are_cut_and_put_right() {
        let recording = Uuid::from_u128(3);
        assert_eq!(heard(recording, 0, 0, 1, " \n"), None);
        let line = heard(recording, 4, -5, -9, &"wo ".repeat(MAX_LINE_CHARS)).expect("a line");
        assert_eq!((line.start_ms, line.end_ms), (0, 0));
        assert_eq!(line.text.chars().count(), MAX_LINE_CHARS);
    }
}
