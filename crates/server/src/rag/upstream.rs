//! The service's JSON (snake_case, `modules/dnd-rag/contract/`), read tolerantly and converted field
//! by field into the module's views. Unknown keys are ignored (the service may add fields), missing
//! ones take defaults, and enum values this version doesn't know become `Unknown`. Nothing is passed
//! through as a whole: the service's session ids, its own source URLs and its free-form `data` have
//! no field to land in. Ids are checked against the contract's patterns (an item with a bad id is
//! dropped; a response whose own id is bad is malformed), strings are capped at 64 KiB and lists at
//! 2000 items.

use std::collections::BTreeMap;

use loreforge_domain::rag::{
    RagAnswerKind, RagAnswerTurn, RagCandidate, RagEntitySummary, RagEntityView, RagIngestView, RagJobStatus,
    RagJobView, RagLlmView, RagLookupKind, RagLookupView, RagProvenance, RagRoll, RagRollAlternative,
    RagRollExcluded, RagRollOption, RagRollOutcome, RagRollRow, RagRollSource, RagRollTable, RagSource,
    RagStatsView, RagStatusView, RagSuggestion, RagSuggestionKind, RagSuggestionTurn, RagTurnView,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use time::OffsetDateTime;

use super::ids::{is_book_id, is_entity_id, is_job_id};

/// The longest string passed on, in bytes.
pub const MAX_STRING: usize = 64 * 1024;
/// The most items of one list passed on.
pub const MAX_ITEMS: usize = 2000;

/// The service answered with something that isn't what the contract describes.
#[derive(Debug, thiserror::Error)]
#[error("the RAG service sent a malformed answer: {0}")]
pub struct Malformed(pub String);

fn malformed(what: impl Into<String>) -> Malformed {
    Malformed(what.into())
}

/// Parses a JSON body.
pub fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Malformed> {
    serde_json::from_slice(bytes).map_err(|err| malformed(err.to_string()))
}

/// Cuts `text` to at most [`MAX_STRING`] bytes, at a character boundary.
fn capped(mut text: String) -> String {
    if text.len() > MAX_STRING {
        let mut end = MAX_STRING;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

fn capped_opt(text: Option<String>) -> Option<String> {
    text.map(capped)
}

/// Converts each item, dropping those that don't convert, and keeps at most [`MAX_ITEMS`].
fn items<T, U>(list: Vec<T>, convert: impl FnMut(T) -> Option<U>) -> Vec<U> {
    list.into_iter().filter_map(convert).take(MAX_ITEMS).collect()
}

fn entity_id(id: String) -> Option<String> {
    is_entity_id(&id).then_some(id)
}

fn book_id(id: String) -> Option<String> {
    is_book_id(&id).then_some(id)
}

/// A unix-ms timestamp.
fn timestamp(ms: i64) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok()
}

// ---- errors -------------------------------------------------------------------------------------

/// `{"error": code, "message": …}`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ErrorBody {
    pub error: String,
}

// ---- status -------------------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Status {
    version: Option<String>,
    ready: bool,
    llm: Llm,
    stats: Option<Stats>,
    ingest: Ingest,
    max_upload_mb: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Llm {
    enabled: bool,
    model: Option<String>,
    available: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Stats {
    entities: u64,
    by_kind: BTreeMap<String, u64>,
    files: u64,
    needs_review: u64,
    passages: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Ingest {
    running: Option<String>,
    queued: u64,
}

impl Status {
    /// The status view of a reachable service. `max_upload_mb` is the gateway's own limit.
    pub fn into_view(self, max_upload_mb: u64) -> RagStatusView {
        let max_upload_mb = match self.max_upload_mb {
            0 => max_upload_mb,
            theirs => theirs.min(max_upload_mb),
        };
        RagStatusView {
            configured: true,
            reachable: true,
            ready: self.ready,
            version: capped_opt(self.version),
            llm: RagLlmView {
                enabled: self.llm.enabled,
                model: capped_opt(self.llm.model),
                available: self.llm.available,
            },
            stats: self.stats.map(|stats| RagStatsView {
                entities: stats.entities,
                by_kind: stats
                    .by_kind
                    .into_iter()
                    .take(MAX_ITEMS)
                    .map(|(kind, count)| (capped(kind), count))
                    .collect(),
                files: stats.files,
                needs_review: stats.needs_review,
                passages: stats.passages,
            }),
            ingest: RagIngestView {
                running: self.ingest.running.filter(|id| is_job_id(id)),
                queued: self.ingest.queued,
            },
            max_upload_mb,
        }
    }
}

/// The status view when the module is configured but the service didn't answer properly.
pub fn unreachable_status(max_upload_mb: u64) -> RagStatusView {
    RagStatusView {
        configured: true,
        reachable: false,
        ready: false,
        version: None,
        llm: RagLlmView::default(),
        stats: None,
        ingest: RagIngestView::default(),
        max_upload_mb,
    }
}

/// The status view when `RAG_URL` isn't set.
pub fn unconfigured_status() -> RagStatusView {
    RagStatusView {
        configured: false,
        reachable: false,
        ready: false,
        version: None,
        llm: RagLlmView::default(),
        stats: None,
        ingest: RagIngestView::default(),
        max_upload_mb: 0,
    }
}

// ---- lookup and entities ------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LookupKind {
    Statblock,
    Field,
    Faceted,
    Disambiguation,
    NotFound,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Lookup {
    query: String,
    kind: LookupKind,
    stage: String,
    text: String,
    citation: Option<String>,
    resolved_from: Option<String>,
    entity: Option<EntitySummary>,
    candidates: Vec<Candidate>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Provenance {
    Digital,
    OcrDerived,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct EntitySummary {
    id: String,
    name: String,
    kind: String,
    cr: Option<f64>,
    provenance: Provenance,
    needs_review: bool,
    pages: Vec<u32>,
    source_pdf: String,
    book_id: String,
    exportable: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Candidate {
    id: String,
    name: String,
    cr: Option<f64>,
    citation: String,
    score: f64,
    stage: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Entity {
    entity: Option<EntitySummary>,
    text: String,
    citation: String,
}

impl EntitySummary {
    fn into_view(self) -> Option<RagEntitySummary> {
        Some(RagEntitySummary {
            id: entity_id(self.id)?,
            name: capped(self.name),
            kind: capped(self.kind),
            cr: self.cr,
            provenance: match self.provenance {
                Provenance::Digital => RagProvenance::Digital,
                Provenance::OcrDerived => RagProvenance::OcrDerived,
                Provenance::Unknown => RagProvenance::Unknown,
            },
            needs_review: self.needs_review,
            pages: self.pages.into_iter().take(MAX_ITEMS).collect(),
            source_pdf: capped(self.source_pdf),
            book_id: book_id(self.book_id)?,
            exportable: self.exportable,
        })
    }
}

impl Lookup {
    pub fn into_view(self) -> RagLookupView {
        RagLookupView {
            query: capped(self.query),
            kind: match self.kind {
                LookupKind::Statblock => RagLookupKind::Statblock,
                LookupKind::Field => RagLookupKind::Field,
                LookupKind::Faceted => RagLookupKind::Faceted,
                LookupKind::Disambiguation => RagLookupKind::Disambiguation,
                LookupKind::NotFound => RagLookupKind::NotFound,
                LookupKind::Unknown => RagLookupKind::Unknown,
            },
            stage: capped(self.stage),
            text: capped(self.text),
            citation: capped_opt(self.citation),
            resolved_from: capped_opt(self.resolved_from),
            entity: self.entity.and_then(EntitySummary::into_view),
            candidates: items(self.candidates, |candidate| {
                Some(RagCandidate {
                    id: entity_id(candidate.id)?,
                    name: capped(candidate.name),
                    cr: candidate.cr,
                    citation: capped(candidate.citation),
                    score: candidate.score,
                    stage: capped(candidate.stage),
                })
            }),
        }
    }
}

impl Entity {
    pub fn into_view(self) -> Result<RagEntityView, Malformed> {
        let entity = self
            .entity
            .and_then(EntitySummary::into_view)
            .ok_or_else(|| malformed("the entity is missing or has a malformed id"))?;
        Ok(RagEntityView {
            entity,
            text: capped(self.text),
            citation: capped(self.citation),
        })
    }
}

// ---- chat ---------------------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AnswerKind {
    Answer,
    NotFound,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AnswerTurn {
    kind: AnswerKind,
    text: String,
    sources: Vec<Source>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Source {
    citation: String,
    source_pdf: String,
    book_id: String,
    page: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SuggestionKind {
    Suggestion,
    NotFound,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SuggestionTurn {
    kind: SuggestionKind,
    reply: String,
    query_used: String,
    suggestions: Vec<Suggestion>,
    roll: Option<Roll>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Suggestion {
    id: String,
    name: String,
    kind: String,
    cr: Option<f64>,
    citation: String,
    reason: String,
    summary: String,
    needs_review: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RollOutcome {
    Hit,
    UnreliableText,
    Missing,
    Ambiguous,
    Refused,
    Clarify,
    NotFound,
    NotRolled,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Roll {
    outcome: RollOutcome,
    message: String,
    lead: String,
    table: Option<RollTable>,
    dice: String,
    dice_source: String,
    value: Option<i64>,
    value_source: String,
    status: String,
    caveat: String,
    rows: Vec<RollRow>,
    source: Option<RollSource>,
    options: Vec<RollOption>,
    excluded: Vec<RollExcluded>,
    alternatives: Vec<RollAlternative>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RollTable {
    id: String,
    name: String,
    citation: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RollRow {
    lo: i64,
    hi: i64,
    key: String,
    text: String,
    page: Option<u32>,
    #[serde(rename = "match")]
    matched: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RollSource {
    entity_id: String,
    page: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RollOption {
    id: String,
    name: String,
    citation: String,
    die: String,
    preview: String,
    rollable: bool,
    note: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RollExcluded {
    id: String,
    name: String,
    citation: String,
    why: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RollAlternative {
    card: u32,
    id: String,
    name: String,
    citation: String,
    say: String,
}

impl Roll {
    fn into_view(self) -> RagRoll {
        RagRoll {
            outcome: match self.outcome {
                RollOutcome::Hit => RagRollOutcome::Hit,
                RollOutcome::UnreliableText => RagRollOutcome::UnreliableText,
                RollOutcome::Missing => RagRollOutcome::Missing,
                RollOutcome::Ambiguous => RagRollOutcome::Ambiguous,
                RollOutcome::Refused => RagRollOutcome::Refused,
                RollOutcome::Clarify => RagRollOutcome::Clarify,
                RollOutcome::NotFound => RagRollOutcome::NotFound,
                RollOutcome::NotRolled => RagRollOutcome::NotRolled,
                RollOutcome::Unknown => RagRollOutcome::Unknown,
            },
            message: capped(self.message),
            lead: capped(self.lead),
            table: self.table.and_then(|table| {
                Some(RagRollTable {
                    id: entity_id(table.id)?,
                    name: capped(table.name),
                    citation: capped(table.citation),
                })
            }),
            dice: capped(self.dice),
            dice_source: capped(self.dice_source),
            value: self.value,
            value_source: capped(self.value_source),
            status: capped(self.status),
            caveat: capped(self.caveat),
            rows: items(self.rows, |row| {
                Some(RagRollRow {
                    lo: row.lo,
                    hi: row.hi,
                    key: capped(row.key),
                    text: capped(row.text),
                    page: row.page,
                    matched: row.matched,
                })
            }),
            source: self.source.and_then(|source| {
                Some(RagRollSource {
                    entity_id: entity_id(source.entity_id)?,
                    page: source.page,
                })
            }),
            options: items(self.options, |option| {
                Some(RagRollOption {
                    id: entity_id(option.id)?,
                    name: capped(option.name),
                    citation: capped(option.citation),
                    die: capped(option.die),
                    preview: capped(option.preview),
                    rollable: option.rollable,
                    note: capped(option.note),
                })
            }),
            excluded: items(self.excluded, |excluded| {
                Some(RagRollExcluded {
                    id: entity_id(excluded.id)?,
                    name: capped(excluded.name),
                    citation: capped(excluded.citation),
                    why: capped(excluded.why),
                })
            }),
            alternatives: items(self.alternatives, |alternative| {
                Some(RagRollAlternative {
                    card: alternative.card,
                    id: entity_id(alternative.id)?,
                    name: capped(alternative.name),
                    citation: capped(alternative.citation),
                    say: capped(alternative.say),
                })
            }),
        }
    }
}

/// A chat turn: discriminated by `mode`. A mode this version doesn't know is malformed.
pub fn turn(bytes: &[u8]) -> Result<RagTurnView, Malformed> {
    let value: serde_json::Value = parse(bytes)?;
    let mode = value
        .get("mode")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    match mode.as_str() {
        "answer" => {
            let answer: AnswerTurn = from_value(value)?;
            Ok(RagTurnView::Answer(Box::new(RagAnswerTurn {
                kind: match answer.kind {
                    AnswerKind::Answer => RagAnswerKind::Answer,
                    AnswerKind::NotFound => RagAnswerKind::NotFound,
                    AnswerKind::Unknown => RagAnswerKind::Unknown,
                },
                text: capped(answer.text),
                sources: items(answer.sources, |source| {
                    Some(RagSource {
                        citation: capped(source.citation),
                        source_pdf: capped(source.source_pdf),
                        book_id: book_id(source.book_id)?,
                        page: source.page,
                    })
                }),
            })))
        }
        "suggestion" => {
            let turn: SuggestionTurn = from_value(value)?;
            Ok(RagTurnView::Suggestion(Box::new(RagSuggestionTurn {
                kind: match turn.kind {
                    SuggestionKind::Suggestion => RagSuggestionKind::Suggestion,
                    SuggestionKind::NotFound => RagSuggestionKind::NotFound,
                    SuggestionKind::Unknown => RagSuggestionKind::Unknown,
                },
                reply: capped(turn.reply),
                query_used: capped(turn.query_used),
                suggestions: items(turn.suggestions, |suggestion| {
                    Some(RagSuggestion {
                        id: entity_id(suggestion.id)?,
                        name: capped(suggestion.name),
                        kind: capped(suggestion.kind),
                        cr: suggestion.cr,
                        citation: capped(suggestion.citation),
                        reason: capped(suggestion.reason),
                        summary: capped(suggestion.summary),
                        needs_review: suggestion.needs_review,
                    })
                }),
                roll: turn.roll.map(Roll::into_view),
            })))
        }
        "roll" => {
            let roll: Roll = from_value(value)?;
            Ok(RagTurnView::Roll(Box::new(roll.into_view())))
        }
        _ => Err(malformed("a chat turn of an unknown mode")),
    }
}

fn from_value<T: DeserializeOwned>(value: serde_json::Value) -> Result<T, Malformed> {
    serde_json::from_value(value).map_err(|err| malformed(err.to_string()))
}

// ---- ingest jobs --------------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum JobStatus {
    Queued,
    Running,
    Done,
    Error,
    #[default]
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Job {
    id: String,
    status: JobStatus,
    files: Vec<String>,
    entities: Option<u64>,
    error: Option<String>,
    created_at: i64,
    finished_at: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Jobs {
    jobs: Vec<Job>,
}

impl Job {
    pub fn into_view(self) -> Result<RagJobView, Malformed> {
        if !is_job_id(&self.id) {
            return Err(malformed("a job id doesn't match the contract"));
        }
        Ok(RagJobView {
            id: self.id,
            status: match self.status {
                JobStatus::Queued => RagJobStatus::Queued,
                JobStatus::Running => RagJobStatus::Running,
                JobStatus::Done => RagJobStatus::Done,
                JobStatus::Error => RagJobStatus::Error,
                JobStatus::Unknown => RagJobStatus::Unknown,
            },
            files: items(self.files, |file| Some(capped(file))),
            entities: self.entities,
            error: capped_opt(self.error),
            created_at: timestamp(self.created_at).ok_or_else(|| malformed("a job's created_at"))?,
            finished_at: self.finished_at.and_then(timestamp),
        })
    }
}

impl Jobs {
    /// The jobs whose ids match the contract, newest first as the service lists them.
    pub fn into_view(self) -> Vec<RagJobView> {
        items(self.jobs, |job| job.into_view().ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_capped_at_a_character_boundary() {
        let long = "ä".repeat(MAX_STRING);
        let cut = capped(long);
        assert!(cut.len() <= MAX_STRING);
        assert!(cut.len() > MAX_STRING - 2);
        assert_eq!(capped("short".to_owned()), "short");
    }

    #[test]
    fn unknown_values_and_keys_are_tolerated() {
        let lookup: Lookup = parse(
            br#"{"query":"x","kind":"something_new","stage":"exact","text":"t","citation":null,
                "entity":null,"candidates":[{"id":"Bad Id","name":"n"},{"id":"good-id","name":"g","score":0.5}],
                "data":{"anything":[1,2]},"session_id":"abc","source_url":"/api/source/x"}"#,
        )
        .expect("parses");
        let view = lookup.into_view();
        assert_eq!(view.kind, RagLookupKind::Unknown);
        assert_eq!(view.candidates.len(), 1, "the bad id is dropped");
        assert_eq!(view.candidates[0].id, "good-id");
        let json = serde_json::to_string(&view).expect("serializes");
        for leaked in ["anything", "session_id", "source_url", "/api/source"] {
            assert!(!json.contains(leaked), "{leaked} in {json}");
        }
    }

    #[test]
    fn a_turn_of_an_unknown_mode_is_malformed() {
        assert!(turn(br#"{"mode":"poem","text":"roses"}"#).is_err());
        assert!(turn(br#"{"text":"no mode"}"#).is_err());
        assert!(turn(b"not json").is_err());
    }

    #[test]
    fn a_roll_keeps_its_source_but_never_its_url() {
        let turn = turn(
            br#"{"mode":"roll","outcome":"hit","source":{"entity_id":"t-p4","page":4},
                "source_url":"/api/source/t-p4?page=4","session_id":"0123456789abcdef"}"#,
        )
        .expect("parses");
        let RagTurnView::Roll(roll) = &turn else {
            panic!("a roll");
        };
        assert_eq!(
            roll.source,
            Some(RagRollSource {
                entity_id: "t-p4".to_owned(),
                page: Some(4)
            })
        );
        let json = serde_json::to_string(&turn).expect("serializes");
        assert!(
            !json.contains("source_url")
                && !json.contains("/api/source")
                && !json.contains("0123456789abcdef")
        );
    }

    #[test]
    fn a_job_with_a_bad_id_is_malformed() {
        let job: Job = parse(br#"{"id":"../../etc","status":"done","created_at":0}"#).expect("parses");
        assert!(job.into_view().is_err());
        let job: Job =
            parse(br#"{"id":"3f2a9c1b7d4e","status":"later","created_at":1791590400000}"#).expect("parses");
        let view = job.into_view().expect("valid");
        assert_eq!(view.status, RagJobStatus::Unknown);
        assert_eq!(view.created_at.unix_timestamp(), 1_791_590_400);
    }

    #[test]
    fn the_upload_limit_is_the_smaller_one() {
        let status: Status = parse(br#"{"ready":true,"max_upload_mb":100}"#).expect("parses");
        assert_eq!(status.into_view(1536).max_upload_mb, 100);
        let status: Status = parse(br#"{"ready":true,"max_upload_mb":4096}"#).expect("parses");
        assert_eq!(status.into_view(1536).max_upload_mb, 1536);
        let status: Status = parse(br#"{"ready":false}"#).expect("parses");
        assert_eq!(status.into_view(1536).max_upload_mb, 1536);
    }
}
