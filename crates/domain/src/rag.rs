//! Sourcebooks (the optional DnD RAG module, feature `rag`): the DM's own rulebook library.
//!
//! The library is the DM's private reference, never world content: players don't see it at all,
//! and neither does a DM viewing as a player. A handler can only send its views with a
//! [`RagGrant`], which only a DM's own session gets, and only the module's view types can be
//! projected with it ([`RagView`] is sealed).
//!
//! The views mirror the RAG service's contract (`modules/dnd-rag/contract/`) in camelCase. The
//! server converts the service's answers into them field by field, so nothing the service adds
//! (its session ids, its own source URLs, free-form debug data) can pass through.

use std::collections::BTreeMap;

use serde::Serialize;
use time::OffsetDateTime;

use crate::accounts::NotPermitted;
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// Proof that the viewer may use the Sourcebooks module.
#[derive(Debug)]
pub struct RagGrant {
    _private: (),
}

/// Issues a [`RagGrant`] to a DM. The server resolves a DM viewing as a player to that player, so
/// view-as never gets one.
pub fn authorize_rag(viewer: &Viewer) -> Result<RagGrant, NotPermitted> {
    viewer.require_dm().map(|()| RagGrant { _private: () })
}

mod sealed {
    pub trait Sealed {}
}

/// The module's view types: the only ones [`project_rag`] accepts. Sealed.
pub trait RagView: sealed::Sealed {}

macro_rules! rag_views {
    ($($ty:ty),* $(,)?) => {
        $(
            impl sealed::Sealed for $ty {}
            impl RagView for $ty {}
        )*
    };
}

rag_views!(
    RagModuleView,
    RagInstallerView,
    RagPreflightView,
    RagStatusView,
    RagLookupView,
    RagEntityView,
    RagTurnView,
    RagJobView,
    Vec<RagJobView>,
);

/// A Sourcebooks view, for the DM holding the grant.
pub fn project_rag<T: RagView>(_grant: &RagGrant, view: T) -> Projected<T> {
    Projected::new(view)
}

// ---- the module switch and its install ---------------------------------------------------------

/// Whether Sourcebooks is switched on (Admin → Modules, ADR-147), and what the module manager shows
/// of its install where this server has one (ADR-153). While it is off, every `/api/v1/rag` route
/// answers 404, as in a build without the module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagModuleView {
    /// Whether the module is on.
    pub enabled: bool,
    /// Whether `RAG_URL` and `RAG_TOKEN` are set by hand. Then the module can always be switched
    /// on; otherwise only once the module manager has installed it.
    pub configured: bool,
    /// The module manager, where this server has one (`MODMAN_URL`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installer: Option<RagInstallerView>,
}

/// What the module manager shows of the Sourcebooks install.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagInstallerView {
    /// Whether the manager answered. When it didn't, nothing below is known.
    pub reachable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<RagInstallState>,
    /// The books and their index.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library: Option<RagStoredView>,
    /// The downloaded models, the language model included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<RagStoredView>,
    /// The install or uninstall running now, or the last one since the manager started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<RagInstallJobView>,
    /// The shared parts the module needs, such as the language model server, and who else uses
    /// them. Empty when the manager says nothing of them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<RagComponentView>,
}

/// A part several modules share, as Docker shows it: the language model server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagComponentView {
    pub key: String,
    /// Its container exists.
    pub present: bool,
    pub running: bool,
    /// The image it was created from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Its image is older than the Assistant accepts (0.8.0).
    pub outdated: bool,
    /// It was created with a GPU.
    pub gpu: bool,
    /// It is reachable by the alias `ollama` on the Assistant's network.
    pub on_gateway: bool,
    /// The other installed modules that need it.
    pub used_by: Vec<String>,
}

impl RagInstallerView {
    /// The manager didn't answer.
    pub fn unreachable() -> Self {
        Self {
            reachable: false,
            state: None,
            library: None,
            models: None,
            job: None,
            components: Vec::new(),
        }
    }
}

/// The install as Docker shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagInstallState {
    NotInstalled,
    Installing,
    Uninstalling,
    /// Running, while its health check hasn't passed yet.
    Starting,
    Installed,
    /// Some of its containers are missing, stopped or unhealthy.
    Failed,
}

/// Data the module keeps on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagStoredView {
    /// Whether it is there.
    pub present: bool,
    /// Whether it is a folder on the host (`RAG_PDF_DIR`, `RAG_MODELS_DIR`), which an uninstall
    /// never deletes.
    pub host_folder: bool,
}

/// An install or uninstall, with its steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagInstallJobView {
    pub action: RagInstallAction,
    pub state: RagInstallJobState,
    pub steps: Vec<RagInstallStepView>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub finished_at: Option<OffsetDateTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RagInstallErrorView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagInstallAction {
    Install,
    Uninstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagInstallJobState {
    Running,
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagInstallStepView {
    pub name: RagInstallStep,
    pub state: RagInstallStepState,
    /// How far a download or build is, where Docker says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    /// Why it was skipped, or what it left in place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<RagInstallNote>,
}

/// The steps of an install (`check` … `start`) and of an uninstall (`stop` … `images`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagInstallStep {
    Check,
    Build,
    Pull,
    Create,
    Models,
    LanguageModel,
    Start,
    Stop,
    Library,
    Images,
    /// A step this version doesn't know.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagInstallStepState {
    Pending,
    Running,
    Done,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagInstallNote {
    /// Nothing to do.
    NotNeeded,
    /// Kept, as asked.
    Kept,
    /// Kept, because another module still uses it.
    Shared,
    /// The image stays: other containers use it.
    ImageKept,
    /// A folder on the host, which is never deleted.
    HostFolderKept,
    /// An existing model server whose version couldn't be read from its tag.
    ImageUnverified,
    Other,
}

/// Why an install or uninstall failed, with the last lines Docker printed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagInstallErrorView {
    pub code: RagInstallError,
    pub step: RagInstallStep,
    pub detail: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagInstallError {
    BuildFailed,
    PullFailed,
    ModelsFailed,
    LanguageModelFailed,
    StartFailed,
    RemoveFailed,
    InsufficientDisk,
    DockerUnavailable,
    /// The manager can't tell its Compose project (`MODMAN_PROJECT`).
    ProjectUnknown,
    /// The model server that is there is older than the Assistant needs (0.8.0).
    OllamaOutdated,
    /// The model server that is there isn't on the Assistant's network under the alias `ollama`.
    OllamaNetwork,
    Other,
}

/// What an install needs, checked before it starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagPreflightView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker_version: Option<String>,
    /// Whether the module's containers get the NVIDIA GPU.
    pub gpu: bool,
    /// Free space where Docker keeps images and volumes, where it can be told.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    /// About how much the install downloads and builds.
    pub needed_bytes: u64,
    /// Whether that fits; also true when the free space can't be told.
    pub enough_space: bool,
    /// What the install would take over as it is instead of fetching again.
    pub existing: RagExistingView,
    /// The shared parts the module needs, and who else uses them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<RagComponentView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagExistingView {
    pub containers: bool,
    pub image: bool,
    pub library: bool,
    pub models: bool,
}

// ---- status -------------------------------------------------------------------------------------

/// Whether the module is set up and its service is up, and what the library holds.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagStatusView {
    /// Whether `RAG_URL` and `RAG_TOKEN` are set. When not, nothing else is asked of the service.
    pub configured: bool,
    /// Whether the service answered (with the right token).
    pub reachable: bool,
    /// Whether the service has loaded its index. Until it has, lookups and chat answer 503.
    pub ready: bool,
    /// The service's version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub llm: RagLlmView,
    /// What the library holds; absent until the index is loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats: Option<RagStatsView>,
    pub ingest: RagIngestView,
    /// The largest book upload accepted, in MiB: the smaller of `RAG_MAX_UPLOAD_MB` and the
    /// service's own limit. 0 while the module isn't configured.
    pub max_upload_mb: u64,
}

/// The language model behind chat.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagLlmView {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Whether the model answered recently.
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagStatsView {
    pub entities: u64,
    /// Entities per kind (`creature`, `spell`, …).
    pub by_kind: BTreeMap<String, u64>,
    /// Books in the library.
    pub files: u64,
    /// Entities whose text should be checked against the page (OCR).
    pub needs_review: u64,
    pub passages: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagIngestView {
    /// The id of the job being processed, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub running: Option<String>,
    /// Jobs waiting.
    pub queued: u64,
}

// ---- lookup and entities ------------------------------------------------------------------------

/// The answer to a lookup: a statblock, one field of one, a disambiguation or nothing found. It
/// never involves the language model.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagLookupView {
    /// The query as the service understood it.
    pub query: String,
    pub kind: RagLookupKind,
    /// How it matched (`exact`, `fuzzy`, `semantic`, …).
    pub stage: String,
    /// The answer, verbatim from the book where it quotes one.
    pub text: String,
    /// Where the answer comes from, as `[book.pdf p.N]`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation: Option<String>,
    /// The name the query was resolved to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_from: Option<String>,
    /// The matched entity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity: Option<RagEntitySummary>,
    /// Near matches, best first.
    pub candidates: Vec<RagCandidate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagLookupKind {
    Statblock,
    Field,
    Faceted,
    Disambiguation,
    NotFound,
    /// A kind this version doesn't know yet.
    Unknown,
}

/// One entity of the library: a creature, spell, item, table, ….
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagEntitySummary {
    pub id: String,
    pub name: String,
    /// `creature`, `spell`, `item`, `subclass`, `feat`, `table`, ….
    pub kind: String,
    /// Challenge rating, for creatures.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cr: Option<f64>,
    pub provenance: RagProvenance,
    /// Whether the text came from OCR and should be checked against the page.
    pub needs_review: bool,
    /// The pages it is printed on.
    pub pages: Vec<u32>,
    /// The book's file name.
    pub source_pdf: String,
    pub book_id: String,
    /// Whether it can be exported for Foundry VTT.
    pub exportable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagProvenance {
    /// Read from the PDF's text layer.
    Digital,
    /// Read from a scan.
    OcrDerived,
    Unknown,
}

/// A near match of a lookup.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagCandidate {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cr: Option<f64>,
    pub citation: String,
    pub score: f64,
    pub stage: String,
}

/// An entity with its verbatim text.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagEntityView {
    pub entity: RagEntitySummary,
    /// The statblock or entry as printed.
    pub text: String,
    pub citation: String,
}

// ---- chat ---------------------------------------------------------------------------------------

/// One answer in a conversation, by `mode`: an answer from the books, suggestions from the
/// library, or a roll on a table. Each variant carries a single-value `mode` tag, so the generated
/// TypeScript is a discriminated union.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum RagTurnView {
    Answer(Box<RagAnswerTurn>),
    Suggestion(Box<RagSuggestionTurn>),
    Roll(Box<RagRoll>),
}

/// An answer drawn from the books.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagAnswerTurn {
    pub kind: RagAnswerKind,
    /// The answer, with citation markers like `[book.pdf p.12]`.
    pub text: String,
    pub sources: Vec<RagSource>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagAnswerKind {
    Answer,
    NotFound,
    Unknown,
}

/// A page an answer cites.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagSource {
    pub citation: String,
    pub source_pdf: String,
    pub book_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
}

/// Entities from the library that fit what the DM asked for.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagSuggestionTurn {
    pub kind: RagSuggestionKind,
    pub reply: String,
    /// The search the suggestions came from.
    pub query_used: String,
    pub suggestions: Vec<RagSuggestion>,
    /// A roll on the best-fitting table, when one was made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roll: Option<RagRoll>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagSuggestionKind {
    Suggestion,
    NotFound,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagSuggestion {
    pub id: String,
    pub name: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cr: Option<f64>,
    pub citation: String,
    /// Why it fits.
    pub reason: String,
    pub summary: String,
    pub needs_review: bool,
}

/// A roll on a table, or a question back about which table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagRoll {
    pub outcome: RagRollOutcome,
    pub message: String,
    /// Shown before the result: which table, what was not counted.
    pub lead: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<RagRollTable>,
    /// The dice rolled, e.g. `1d8`.
    pub dice: String,
    /// Where the dice came from (`stored`, …).
    pub dice_source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<i64>,
    /// Who rolled: `rng`, or `user` for a roll the DM gave.
    pub value_source: String,
    pub status: String,
    pub caveat: String,
    pub rows: Vec<RagRollRow>,
    /// The page to show next to the result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<RagRollSource>,
    /// Tables to choose from (outcome `clarify`).
    pub options: Vec<RagRollOption>,
    /// Tables that fit but were not counted, and why.
    pub excluded: Vec<RagRollExcluded>,
    /// Other tables the DM can ask for instead.
    pub alternatives: Vec<RagRollAlternative>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagRollOutcome {
    Hit,
    UnreliableText,
    Missing,
    Ambiguous,
    Refused,
    Clarify,
    NotFound,
    NotRolled,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagRollTable {
    pub id: String,
    pub name: String,
    pub citation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagRollRow {
    pub lo: i64,
    pub hi: i64,
    /// The range as printed, e.g. `96–00`.
    pub key: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    /// Whether this row is the one the roll landed on.
    #[serde(rename = "match")]
    pub matched: bool,
}

/// The entity, and the page of it, a roll's table is on: the client fetches its picture from
/// `/rag/entities/{entityId}/source?page=…`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagRollSource {
    pub entity_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagRollOption {
    pub id: String,
    pub name: String,
    pub citation: String,
    /// The table's die, e.g. `1d8`; absent for a table without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub die: Option<String>,
    /// The table's first row, to tell apart tables with the same name.
    pub preview: String,
    pub rollable: bool,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagRollExcluded {
    pub id: String,
    pub name: String,
    pub citation: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagRollAlternative {
    /// Its number among the alternatives, as the DM can refer to it.
    pub card: u32,
    pub id: String,
    pub name: String,
    pub citation: String,
    /// What to say to roll on it instead.
    pub say: String,
}

// ---- ingest jobs --------------------------------------------------------------------------------

/// A book upload being read into the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RagJobView {
    pub id: String,
    pub status: RagJobStatus,
    /// The books' file names.
    pub files: Vec<String>,
    /// How many entities it added, once done (0 for a duplicate).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entities: Option<u64>,
    /// Why it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The book already in the library that this upload duplicates (its path in the library, as
    /// citations name it). The upload then added no entries of its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate_of: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum RagJobStatus {
    Queued,
    Running,
    Done,
    Error,
    Unknown,
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::accounts::Role;

    #[test]
    fn only_dms_get_a_grant() {
        assert!(authorize_rag(&Viewer::new(Uuid::nil(), Role::Dm)).is_ok());
        assert_eq!(
            authorize_rag(&Viewer::new(Uuid::nil(), Role::Player)).err(),
            Some(NotPermitted)
        );
    }

    #[test]
    fn a_dm_viewing_as_a_player_gets_no_grant() {
        // The server resolves view-as to the player's own viewer before anything is authorized.
        let player = Uuid::from_u128(7);
        let viewing_as = Viewer::new(player, Role::Player);
        assert_eq!(authorize_rag(&viewing_as).err(), Some(NotPermitted));
    }

    #[test]
    fn turns_are_tagged_by_mode() {
        let turn = RagTurnView::Answer(Box::new(RagAnswerTurn {
            kind: RagAnswerKind::NotFound,
            text: "Nothing.".to_owned(),
            sources: Vec::new(),
        }));
        assert_eq!(
            serde_json::to_value(&turn).ok(),
            Some(
                serde_json::json!({"mode": "answer", "kind": "notFound", "text": "Nothing.", "sources": []})
            )
        );
    }

    #[test]
    fn a_roll_row_says_match() {
        let row = RagRollRow {
            lo: 7,
            hi: 7,
            key: "7".to_owned(),
            text: "A cart.".to_owned(),
            page: None,
            matched: true,
        };
        assert_eq!(
            serde_json::to_value(&row).ok(),
            Some(serde_json::json!({"lo": 7, "hi": 7, "key": "7", "text": "A cart.", "match": true}))
        );
    }
}
