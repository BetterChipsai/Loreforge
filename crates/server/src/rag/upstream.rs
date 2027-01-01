//! The service's JSON (snake_case, `modules/dnd-rag/contract/`), read tolerantly and converted field
//! by field into the module's views. Unknown keys are ignored (the service may add fields), missing
//! ones take defaults, the values the contract calls "or null" are `Option`s, and enum values this
//! version doesn't know become `Unknown`. Nothing is passed through as a whole: the service's
//! session ids, its own source URLs and its free-form `data` have no field to land in. Ids are
//! checked against the contract's patterns (an item with a bad id is dropped; a response whose own
//! id is bad is malformed), strings are capped at 64 KiB and lists at 2000 items.
//!
//! Answers are parsed straight into these types, never into a `serde_json::Value` first, and the
//! list caps apply while parsing: items past the cap are read over without being kept, so an
//! answer within the 8 MiB body limit can't make the gateway allocate much more than its size.

use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use loreforge_domain::rag::{
    RagAnswerKind, RagAnswerTurn, RagCandidate, RagEntitySummary, RagEntityView, RagIngestView, RagJobStatus,
    RagJobView, RagLlmView, RagLookupKind, RagLookupView, RagProvenance, RagRoll, RagRollAlternative,
    RagRollExcluded, RagRollOption, RagRollOutcome, RagRollRow, RagRollSource, RagRollTable, RagSource,
    RagStatsView, RagStatusView, RagSuggestion, RagSuggestionKind, RagSuggestionTurn, RagTurnView,
};
use serde::Deserialize;
use serde::de::{self, DeserializeOwned, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use time::OffsetDateTime;

use super::ids::{is_book_id, is_entity_id, is_job_id};

/// The longest string passed on, in bytes.
pub const MAX_STRING: usize = 64 * 1024;
/// The most items of one list passed on.
pub const MAX_ITEMS: usize = 2000;

/// A list in an answer: at most `N` items are kept, the rest are read over and dropped. `null`
/// reads as an empty list (`visit_none`: serde_json reports `null` to `deserialize_option` that
/// way, so this type and `Counts` are only ever read straight from serde_json, never through a
/// buffered `Value` or `Content`, which would report a unit).
#[derive(Debug)]
pub struct List<T, const N: usize = MAX_ITEMS>(Vec<T>);

impl<T, const N: usize> Default for List<T, N> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T, const N: usize> List<T, N> {
    fn into_vec(self) -> Vec<T> {
        self.0
    }
}

impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for List<T, N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Items<T, const N: usize>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for Items<T, N> {
            type Value = List<T, N>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a list or null")
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(List(Vec::new()))
            }

            fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
                deserializer.deserialize_seq(self)
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::new();
                while items.len() < N {
                    match seq.next_element()? {
                        Some(item) => items.push(item),
                        None => return Ok(List(items)),
                    }
                }
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(List(items))
            }
        }

        deserializer.deserialize_option(Items(PhantomData))
    }
}

/// Counts by name (the library's entities per kind): at most [`MAX_ITEMS`] names are kept, the
/// rest are read over. `null` reads as none.
#[derive(Debug, Default)]
struct Counts(BTreeMap<String, u64>);

impl<'de> Deserialize<'de> for Counts {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries;

        impl<'de> Visitor<'de> for Entries {
            type Value = Counts;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object of counts or null")
            }

            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(Counts::default())
            }

            fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
                deserializer.deserialize_map(self)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut counts = BTreeMap::new();
                let mut read = 0;
                while read < MAX_ITEMS {
                    match map.next_entry::<String, u64>()? {
                        Some((name, count)) => {
                            counts.insert(capped(name), count);
                            read += 1;
                        }
                        None => return Ok(Counts(counts)),
                    }
                }
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Counts(counts))
            }
        }

        deserializer.deserialize_option(Entries)
    }
}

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

/// Converts each item of a (capped) list, dropping those that don't convert.
fn items<T, U, const N: usize>(list: List<T, N>, convert: impl FnMut(T) -> Option<U>) -> Vec<U> {
    list.into_vec().into_iter().filter_map(convert).collect()
}

/// An optional string, capped; an empty one is none.
fn nonempty(text: Option<String>) -> Option<String> {
    capped_opt(text).filter(|text| !text.is_empty())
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
    /// The model a service from before ADR-161 asks for, whatever the gateway names; a newer one
    /// has none of its own and leaves this out.
    model: Option<String>,
    available: bool,
    /// Whether the model the gateway named is downloaded (ADR-161); a service from before it
    /// leaves this out.
    model_ready: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Stats {
    entities: u64,
    by_kind: Counts,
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
    /// The status view of a reachable service. `max_upload_mb` is the gateway's own limit, and
    /// `asked` the model the gateway names in its chat requests: the one the service answers with,
    /// unless it reports one of its own (a service from before ADR-161, which ignores the name).
    pub fn into_view(self, max_upload_mb: u64, asked: Option<&str>) -> RagStatusView {
        let max_upload_mb = match self.max_upload_mb {
            0 => max_upload_mb,
            theirs => theirs.min(max_upload_mb),
        };
        RagStatusView {
            configured: true,
            reachable: true,
            ready: self.ready,
            outdated: false,
            version: capped_opt(self.version),
            llm: match capped_opt(self.llm.model) {
                // Its own model: it can't say whether the named one is there, nor use it.
                Some(own) => RagLlmView {
                    enabled: self.llm.enabled,
                    model: Some(own),
                    available: self.llm.available,
                    model_ready: None,
                },
                None => RagLlmView {
                    enabled: self.llm.enabled,
                    model: capped_opt(asked.map(str::to_owned)),
                    available: self.llm.available,
                    model_ready: self.llm.model_ready.filter(|_| asked.is_some()),
                },
            },
            stats: self.stats.map(|stats| RagStatsView {
                entities: stats.entities,
                by_kind: stats.by_kind.0,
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
        outdated: false,
        version: None,
        llm: RagLlmView::default(),
        stats: None,
        ingest: RagIngestView::default(),
        max_upload_mb,
    }
}

/// The status view while the service speaks another version of the contract.
pub fn outdated_status(max_upload_mb: u64) -> RagStatusView {
    RagStatusView {
        reachable: true,
        outdated: true,
        ..unreachable_status(max_upload_mb)
    }
}

/// The status view when `RAG_URL` isn't set.
pub fn unconfigured_status() -> RagStatusView {
    RagStatusView {
        configured: false,
        reachable: false,
        ready: false,
        outdated: false,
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
    candidates: List<Candidate>,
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
    pages: List<u32>,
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
            pages: self.pages.into_vec(),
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
    sources: List<Source>,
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
    suggestions: List<Suggestion>,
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
    rows: List<RollRow>,
    source: Option<RollSource>,
    options: List<RollOption>,
    excluded: List<RollExcluded>,
    alternatives: List<RollAlternative>,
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
    die: Option<String>,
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
                    die: nonempty(option.die),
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

/// Only a turn's `mode`: every other key is read over without being kept.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Mode {
    mode: Option<String>,
}

/// A chat turn: discriminated by `mode`. A mode this version doesn't know is malformed. The body
/// is read twice, for its `mode` and then as that mode's type: never into a tree in between.
pub fn turn(bytes: &[u8]) -> Result<RagTurnView, Malformed> {
    let Mode { mode } = parse(bytes)?;
    match mode.as_deref().unwrap_or_default() {
        "answer" => {
            let answer: AnswerTurn = parse(bytes)?;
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
            let turn: SuggestionTurn = parse(bytes)?;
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
            let roll: Roll = parse(bytes)?;
            Ok(RagTurnView::Roll(Box::new(roll.into_view())))
        }
        _ => Err(malformed("a chat turn of an unknown mode")),
    }
}

// ---- ingest jobs --------------------------------------------------------------------------------

/// The most books of one job passed on (an upload is one book).
const MAX_JOB_FILES: usize = 64;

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
    files: List<String, MAX_JOB_FILES>,
    entities: Option<u64>,
    error: Option<String>,
    created_at: i64,
    finished_at: Option<i64>,
    duplicate_of: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Jobs {
    jobs: List<Job>,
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
            duplicate_of: nonempty(self.duplicate_of),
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
    fn the_status_names_the_model_sourcebooks_answers_with() {
        // A current service has no model of its own (ADR-161): it answers with the one named.
        let current: Status =
            parse(br#"{"ready":true,"llm":{"enabled":true,"available":true,"model_ready":false}}"#)
                .expect("a status");
        let view = current.into_view(100, Some("qwen4:35b-a3b-q4_K_M"));
        assert_eq!(view.llm.model.as_deref(), Some("qwen4:35b-a3b-q4_K_M"));
        assert_eq!(view.llm.model_ready, Some(false));
        // One from before asks for its own, whatever is named, and can't say about another.
        let older: Status = parse(
            br#"{"ready":true,"llm":{"enabled":true,"model":"inkling-2-mini:26b-a5b","available":true}}"#,
        )
        .expect("a status");
        let view = older.into_view(100, Some("qwen4:35b-a3b-q4_K_M"));
        assert_eq!(view.llm.model.as_deref(), Some("inkling-2-mini:26b-a5b"));
        assert_eq!(view.llm.model_ready, None);
        // Nothing named: nothing to tell.
        let unnamed: Status = parse(br#"{"llm":{"enabled":true,"model_ready":true}}"#).expect("a status");
        let view = unnamed.into_view(100, None);
        assert_eq!((view.llm.model, view.llm.model_ready), (None, None));
    }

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
        assert_eq!(status.into_view(1536, None).max_upload_mb, 100);
        let status: Status = parse(br#"{"ready":true,"max_upload_mb":4096}"#).expect("parses");
        assert_eq!(status.into_view(1536, None).max_upload_mb, 1536);
        let status: Status = parse(br#"{"ready":false}"#).expect("parses");
        assert_eq!(status.into_view(1536, None).max_upload_mb, 1536);
    }

    fn fixture(name: &str) -> serde_json::Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../modules/dnd-rag/contract")
            .join(name);
        let bytes = std::fs::read(&path).unwrap_or_else(|err| panic!("reading {}: {err}", path.display()));
        serde_json::from_slice(&bytes).expect("a fixture is JSON")
    }

    /// Sets the value at `path` (keys separated by `.`, `*` for every item of a list) to null.
    fn set_null(value: &mut serde_json::Value, path: &[&str]) {
        match path.split_first() {
            None => *value = serde_json::Value::Null,
            Some((&"*", rest)) => {
                for item in value.as_array_mut().into_iter().flatten() {
                    set_null(item, rest);
                }
            }
            Some((key, rest)) => {
                if let Some(child) = value.get_mut(*key) {
                    set_null(child, rest);
                }
            }
        }
    }

    /// Converts a fixture as the client does, failing the way the client would.
    fn convert(name: &str, value: &serde_json::Value) -> Result<(), Malformed> {
        let bytes = serde_json::to_vec(value).expect("serializes");
        match name {
            "status.json" => parse::<Status>(&bytes).map(|status| drop(status.into_view(1536, None))),
            "entity.json" => parse::<Entity>(&bytes).and_then(Entity::into_view).map(drop),
            "jobs.json" => {
                let jobs = parse::<Jobs>(&bytes)?.into_view();
                let listed = value["jobs"].as_array().map_or(0, Vec::len);
                if jobs.len() == listed {
                    Ok(())
                } else {
                    Err(malformed("a job was dropped"))
                }
            }
            name if name.starts_with("lookup.") => {
                parse::<Lookup>(&bytes).map(|lookup| drop(lookup.into_view()))
            }
            name if name.starts_with("chat.") => turn(&bytes).map(drop),
            name if name.starts_with("job.") => parse::<Job>(&bytes).and_then(Job::into_view).map(drop),
            _ => panic!("no converter for {name}"),
        }
    }

    /// The contract's "or null" values (`contract/README.md`, and `NULLABLE` in the service's
    /// `tests/test_api_contract.py`), per fixture.
    const NULLABLE: &[(&str, &[&str])] = &[
        ("status.json", &["stats", "ingest.running"]),
        ("entity.json", &["entity.cr"]),
        ("chat.answer.json", &["sources.*.page"]),
        ("chat.suggestion.json", &["suggestions.*.cr", "roll"]),
        ("chat.roll.json", ROLL_NULLABLE),
        ("chat.roll_clarify.json", ROLL_NULLABLE),
        ("job.queued.json", JOB_NULLABLE),
        ("job.done.json", JOB_NULLABLE),
        (
            "jobs.json",
            &[
                "jobs.*.entities",
                "jobs.*.error",
                "jobs.*.finished_at",
                "jobs.*.duplicate_of",
            ],
        ),
    ];
    const LOOKUP_NULLABLE: &[&str] = &[
        "citation",
        "resolved_from",
        "entity.cr",
        "candidates.*.cr",
        "entity",
    ];
    const ROLL_NULLABLE: &[&str] = &["table", "value", "source", "rows.*.page", "options.*.die"];
    const JOB_NULLABLE: &[&str] = &["entities", "error", "finished_at", "duplicate_of"];

    #[test]
    fn every_fixture_converts_with_any_of_its_nullable_values_null() {
        let lookups = [
            "lookup.statblock.json",
            "lookup.disambiguation.json",
            "lookup.not_found.json",
            "lookup.field.json",
        ];
        let cases = NULLABLE
            .iter()
            .copied()
            .chain(lookups.iter().map(|name| (*name, LOOKUP_NULLABLE)));
        for (name, paths) in cases {
            let original = fixture(name);
            convert(name, &original).unwrap_or_else(|err| panic!("{name}: {err}"));
            let mut all = original.clone();
            for path in paths {
                let path: Vec<&str> = path.split('.').collect();
                let mut one = original.clone();
                set_null(&mut one, &path);
                convert(name, &one).unwrap_or_else(|err| panic!("{name} with {path:?} null: {err}"));
                set_null(&mut all, &path);
            }
            convert(name, &all).unwrap_or_else(|err| panic!("{name} with all of {paths:?} null: {err}"));
        }
    }

    #[test]
    fn a_roll_without_a_die_table_source_or_value_parses() {
        let mut clarify = fixture("chat.roll_clarify.json");
        for path in ["options.*.die", "table", "source", "value"] {
            set_null(&mut clarify, &path.split('.').collect::<Vec<_>>());
        }
        clarify["options"][1]["die"] = serde_json::json!("1d6");
        let bytes = serde_json::to_vec(&clarify).expect("serializes");
        let RagTurnView::Roll(roll) = turn(&bytes).expect("parses") else {
            panic!("a roll");
        };
        assert_eq!(roll.outcome, RagRollOutcome::Clarify);
        assert_eq!((roll.table, roll.source, roll.value), (None, None, None));
        let dice: Vec<Option<&str>> = roll.options.iter().map(|option| option.die.as_deref()).collect();
        assert_eq!(dice, [None, Some("1d6")]);
        let json = serde_json::to_value(&roll.options[0]).expect("serializes");
        assert!(json.get("die").is_none(), "{json}");

        // The same roll inside a suggestion turn.
        let mut suggestion = fixture("chat.suggestion.json");
        suggestion["roll"] = clarify;
        let bytes = serde_json::to_vec(&suggestion).expect("serializes");
        let RagTurnView::Suggestion(turn) = turn(&bytes).expect("parses") else {
            panic!("a suggestion");
        };
        assert_eq!(turn.roll.map(|roll| roll.options.len()), Some(2));
    }

    #[test]
    fn lists_are_capped_while_they_are_read() {
        let candidates: Vec<String> = (0..MAX_ITEMS + 500)
            .map(|n| format!(r#"{{"id":"entity-{n}","name":"n","score":0.5}}"#))
            .collect();
        let body = format!(
            r#"{{"kind":"disambiguation","candidates":[{}]}}"#,
            candidates.join(",")
        );
        let lookup: Lookup = parse(body.as_bytes()).expect("parses");
        let view = lookup.into_view();
        assert_eq!(view.candidates.len(), MAX_ITEMS);
        assert_eq!(
            view.candidates[MAX_ITEMS - 1].id,
            format!("entity-{}", MAX_ITEMS - 1)
        );

        // Past the cap, items are read over whatever they hold; before it, they must be valid.
        let list: List<u32, 2> = parse(br#"[1, 2, {"deep": [[["x"]]]}, "three", null]"#).expect("parses");
        assert_eq!(list.into_vec(), [1, 2]);
        assert!(parse::<List<u32, 2>>(br#"[1, "two"]"#).is_err());
        assert!(
            parse::<List<u32, 2>>(br#"[1, 2, 3"#).is_err(),
            "still JSON to the end"
        );
        let empty: List<u32> = parse(b"null").expect("parses");
        assert!(empty.into_vec().is_empty());

        let kinds: Vec<String> = (0..MAX_ITEMS + 10).map(|n| format!(r#""kind{n}":{n}"#)).collect();
        let body = format!(
            r#"{{"ready":true,"stats":{{"by_kind":{{{}}}}}}}"#,
            kinds.join(",")
        );
        let status: Status = parse(body.as_bytes()).expect("parses");
        let stats = status.into_view(1, None).stats.expect("stats");
        assert_eq!(stats.by_kind.len(), MAX_ITEMS);
        let status: Status = parse(br#"{"ready":true,"stats":{"by_kind":null}}"#).expect("parses");
        assert!(status.into_view(1, None).stats.expect("stats").by_kind.is_empty());

        let files: Vec<String> = (0..MAX_JOB_FILES + 1).map(|n| format!(r#""{n}.pdf""#)).collect();
        let body = format!(
            r#"{{"id":"3f2a9c1b7d4e","status":"done","created_at":0,"files":[{}]}}"#,
            files.join(",")
        );
        let job: Job = parse(body.as_bytes()).expect("parses");
        assert_eq!(job.into_view().expect("valid").files.len(), MAX_JOB_FILES);
    }

    #[test]
    fn a_suppressed_duplicate_names_the_book_it_duplicates() {
        let jobs: Jobs =
            parse(&serde_json::to_vec(&fixture("jobs.json")).expect("serializes")).expect("parses");
        let jobs = jobs.into_view();
        let duplicate = jobs
            .iter()
            .find(|job| job.duplicate_of.is_some())
            .expect("the fixture has a duplicate");
        assert_eq!(duplicate.status, RagJobStatus::Done);
        assert_eq!(duplicate.entities, Some(0));
        assert_eq!(duplicate.duplicate_of.as_deref(), Some("Example Bestiary.pdf"));
        let json = serde_json::to_value(duplicate).expect("serializes");
        assert_eq!(json["duplicateOf"], "Example Bestiary.pdf");
        // Without a duplicate, the key is absent.
        let other = jobs
            .iter()
            .find(|job| job.duplicate_of.is_none())
            .expect("another job");
        assert!(
            serde_json::to_value(other)
                .expect("serializes")
                .get("duplicateOf")
                .is_none()
        );
        let job: Job = parse(br#"{"id":"3f2a9c1b7d4e","created_at":0,"duplicate_of":""}"#).expect("parses");
        assert_eq!(job.into_view().expect("valid").duplicate_of, None);
    }
}
