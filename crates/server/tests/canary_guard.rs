//! Fail-closed guard for the leak canary (SPEC §11).
//!
//! Every GET operation in the OpenAPI document must be listed here as non-content (its reply type is
//! in `NON_CONTENT_TYPES`) or as covered by the leak-canary fixtures in `tests/canary.rs`. Adding a
//! GET endpoint therefore fails CI until someone decides which it is and, for content, plants
//! sentinels in every slot it can return.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;

use common::canary_mcp::{Sweep, WriteTargets, publish_requests, requests, write_requests};
use loreforge_domain::accounts::Role;
use loreforge_domain::visibility::NON_CONTENT_TYPES;
use loreforge_server::{agent, openapi};
use uuid::Uuid;

/// GET operations whose successful reply is a non-content type.
const NON_CONTENT_OPERATIONS: &[&str] = &["getHealth", "getSetupStatus"];

/// GET operations whose data slots carry sentinels in `tests/canary.rs`.
const CANARY_COVERED_OPERATIONS: &[&str] = &[
    "getMe",
    "listUsers",
    "listInvites",
    // Account data: a person's own tokens; DMs also see everyone's (agent_tokens.rs, canary.rs).
    "listAgentTokens",
    "getAgentAccess",
    "listUniverses",
    "getUniverse",
    "getPageTree",
    "getPage",
    "searchPages",
    "getHome",
    "listRevisions",
    "getRevision",
    "listTrash",
    "listTags",
    "listPages",
    "listAssets",
    "getAssetFile",
    "listMaps",
    "getMap",
    "getMapThumb",
    "getMapImage",
    "getMapTile",
    // DM only: a player gets 403 and no data (ADR-128..130, ADR-139).
    "getInstance",
    "downloadBackup",
    "downloadExport",
    "getUpdateStatus",
    // The Assistant module (ADR-155): DM only, what the host and the DM configured; no world content.
    "getAssistantModule",
    // The modules that come with the releases (ADR-163): DM only (a player and view-as get 403).
    // Their keys and versions, and the module manager's views; no world content.
    "listModules",
    "getModuleInstaller",
    // The assistant chat (ADR-149): the caller's own conversations. Nothing in them comes from a
    // hideable slot: tests/canary_chat.rs runs every read tool as every actor and scans the
    // model's input, the stream, the stored rows and these three GETs for sentinels.
    "getChatStatus",
    "listConversations",
    "getConversation",
    // DM suggestions (ADR-156): DM only (a player gets 403) and two booleans, the switch and
    // whether a model is set up. What the model reads is scanned in tests/suggestions.rs.
    "getSuggestionsModule",
    // A DM's own recovery key (ADR-157): DM only (a player gets 403), and only when their key was
    // made, never the key. tests/recovery_keys.rs covers players, view-as and anonymous callers.
    "getRecoveryKeyStatus",
    // The Plothole finder (ADR-162): DM only (a player and view-as get 403). What the model reads
    // is a DM's view of one universe, scanned in tests/plot_holes.rs; links follow the DM's view.
    "getPlotHoles",
    "getPlotHoleCheck",
    // The Discord recorder (ADR-165): DM only (a player and view-as get 403), in
    // tests/recorder.rs. What was said in a voice channel and who said it; no world content.
    "getRecorderModule",
    "listRecordings",
    "playRecordingTrack",
    "downloadRecording",
    // Transcripts of sessions (ADR-164): DM only (a player and view-as get 403). What was said at
    // the table; tests/transcripts.rs plants words in it and looks for them everywhere else.
    "getTranscripts",
    "getTranscript",
    "playTranscriptRecording",
];

/// The Sourcebooks module's GET operations (feature `rag`): DM only, so a player gets 403 and no
/// data. Their views hold the DM's rulebook library, never world content.
#[cfg(feature = "rag")]
const RAG_OPERATIONS: &[&str] = &[
    "getRagModule",
    "getRagStatus",
    "lookupRag",
    "getRagEntity",
    "getRagEntitySource",
    "downloadRagFoundryEntity",
    "getRagBookPage",
    "downloadRagFoundryLibrary",
    "listRagJobs",
    "getRagJob",
];
#[cfg(not(feature = "rag"))]
const RAG_OPERATIONS: &[&str] = &[];

fn covered(operation: &str) -> bool {
    CANARY_COVERED_OPERATIONS.contains(&operation) || RAG_OPERATIONS.contains(&operation)
}

#[test]
fn every_get_operation_is_classified() {
    let document = serde_json::to_value(openapi::document()).unwrap();
    let paths = document["paths"].as_object().unwrap();
    let mut unclassified = Vec::new();
    for (path, item) in paths {
        if let Some(get) = item.get("get") {
            let id = get["operationId"].as_str().unwrap_or(path);
            if !NON_CONTENT_OPERATIONS.contains(&id) && !covered(id) {
                unclassified.push(format!("{id} ({path})"));
            }
        }
    }
    assert!(
        unclassified.is_empty(),
        "GET operations not covered by the leak canary or listed as non-content: {unclassified:?}"
    );
}

#[test]
fn non_content_types_are_pinned() {
    assert_eq!(
        NON_CONTENT_TYPES,
        &["HealthView", "ErrorEnvelope", "SetupStatusView"]
    );
}

// ---- schema walk ------------------------------------------------------------------------------

/// Response properties (`Schema.property`) that carry a planted sentinel in `tests/common/canary.rs`
/// (hidden ids count: the fixture plants every hidden id as a sentinel).
const SENTINEL_SLOTS: &[&str] = &[
    // A session log whose number is A's only features an open character (derived sessions).
    "SessionLinkView.number",
    // Pages.
    "PageView.id",
    "PageView.title",
    "PageView.slug",
    "PageView.summary",
    "PageView.body",
    "PageLinkView.id",
    "PageLinkView.title",
    "PageLinkView.slug",
    "MentionTargetView.id",
    "MentionTargetView.title",
    "MentionTargetView.slug",
    "MentionTargetView.summary",
    "TagView.name",
    "TreeNodeView.id",
    "TreeNodeView.title",
    "TreeNodeView.slug",
    "TreeNodeView.parentId",
    "SearchHitView.id",
    "SearchHitView.title",
    "SearchHitView.slug",
    "SearchHitView.summary",
    "SearchHitView.universeId",
    // Universes.
    "UniverseView.id",
    "UniverseView.name",
    "UniverseView.summary",
    "UniverseLinkView.id",
    "UniverseLinkView.name",
    // DM-only views, still scanned for players (they get 403 or no `dm` block).
    "StillHiddenView.id",
    "StillHiddenView.label",
    "StillHiddenView.excerpt",
    "TrashedPageView.id",
    "TrashedPageView.title",
    "RevisionDetailView.body",
    "TagAdminView.name",
    // Accounts (M2).
    "MeView.displayName",
    "UserAdminView.displayName",
    "InviteView.presetDisplayName",
    // Agent tokens (ADR-144): a token's name is planted per owner in canary.rs.
    "AgentTokenView.name",
    // Sheets, relations and lists (M4). Sheet fields are covered by rule (see `by_rule`).
    "AccountLinkView.displayName",
    "AccountLinkView.id",
    "PageListItemView.id",
    "PageListItemView.title",
    "PageListItemView.slug",
    "InWorldDate.display",
    "FactView.value.choice.other",
    "FactView.value.text",
    "FactView.value.number",
    "RelationView.id",
    "RelationView.descriptor",
    "RelationView.label",
    // Assets (M5). A file sent to the wrong viewer shows up as its ETag, planted per file.
    "PageImage.assetId",
    "PageImage.alt",
    "AssetView.id",
    "AssetView.filename",
    // Maps (M6, canary_maps.rs). Hidden map, layer, group, pin and image ids are planted too.
    "MapView.id",
    "MapView.title",
    "MapView.description",
    "MapView.baseLabel",
    "MapSummaryView.id",
    "MapSummaryView.title",
    "MapLinkView.id",
    "MapLinkView.title",
    "MapScale.unit",
    "MapImageView.id",
    "LayerView.id",
    "LayerView.name",
    "PinGroupView.id",
    "PinGroupView.name",
    "PinView.id",
    "PinView.label",
    "PinView.description",
    "PinView.floorId",
    "PinView.groupId",
    "PinPlacementView.pinId",
    "PinPlacementView.label",
    // Areas (ADR-134, canary_maps.rs), planted like pins.
    "AreaView.id",
    "AreaView.label",
    "AreaView.description",
    "AreaView.floorId",
    "AreaView.groupId",
    "AreaPlacementView.areaId",
    "AreaPlacementView.label",
    "MapHiddenView.id",
    "MapHiddenView.label",
    "MapHiddenView.excerpt",
    // Search and the home screen (M7). The canary searches every sentinel in full text, so a
    // snippet that showed hidden text would carry its sentinel; feeds list planted summaries, and
    // recaps come from the planted session-log sheets (numbers included).
    "SearchHitView.snippet",
    "FeedItemView.summary",
    "RecapView.excerpt",
    "RecapView.number",
];

const DM_BLOCK: &str = "inside the DM-only `dm` block; differential.rs checks players never receive it";
const DM_ONLY_OPERATION: &str = "only returned by DM-only operations, which answer players with 403";
const ENUM: &str = "an enum value, never world content";
const ACCOUNT: &str = "account data of the caller or, for DMs, of all accounts (M2 canary)";
const DIFFERENTIAL: &str = "not a unique token; differential.rs changes it where B can't see it and checks that B's \
     responses stay byte-identical";
const METADATA: &str = "a key from the kinds' public metadata, never world content";
const IMAGE_SIZE: &str = "the size of a map image whose id is planted: it only travels with that id";
const VISIBLE_CHANGE: &str = "the viewer's own visible_changed_at (SPEC §7): differential.rs changes everything B can't see \
     and checks that B's responses, these timestamps included, stay byte-identical";

const CHAT_OWN: &str = "the caller's own chat (ADR-149): text they typed or the assistant wrote from what they could read; \
     canary_chat.rs scans it for every actor's unentitled sentinels";
const CHAT_CARD: &str = "a confirmation card of the DM's own-view chat (ADR-150): built from fixed templates and the DM's own \
     titles, stored and served in the DM's own-view conversation only (a player or a view-as DM holds no write grant, so \
     the card is left out of their projection); chat_writes.rs scans every player surface for the sentinels it carries";
const CHAT_LINK: &str = "a step's or an answer's page or map id, sent only while the viewer can see the target \
     (checked per read, ADR-160 for answers); canary_chat.rs asserts each link against the REST-visible set";

/// Response properties that can't hold hidden world content, with the reason.
const NOT_HIDEABLE: &[(&str, &str)] = &[
    // DM suggestions (ADR-156): the switch and whether a model is set up.
    ("SuggestionsModuleView.enabled", DM_ONLY_OPERATION),
    ("SuggestionsModuleView.modelAvailable", DM_ONLY_OPERATION),
    // A DM's own recovery key status (ADR-157): when their key was made, never the key.
    ("RecoveryKeyStatusView.createdAt", DM_ONLY_OPERATION),
    // The assistant chat (ADR-149).
    ("ChatStatusView.available", ENUM),
    ("ChatStatusView.maxMessageChars", ENUM),
    ("ChatStatusView.cloud", ENUM),
    ("ChatStatusView.rulebooksWithheld", ENUM),
    // The Assistant module (ADR-155): configuration the DM set, never world content.
    ("AssistantModuleView.enabled", DM_ONLY_OPERATION),
    ("AssistantModuleView.available", DM_ONLY_OPERATION),
    ("AssistantModuleView.provider", ENUM),
    ("AssistantLocalView.source", ENUM),
    ("AssistantLocalView.host", DM_ONLY_OPERATION),
    ("AssistantLocalView.model", DM_ONLY_OPERATION),
    ("AssistantLocalView.numCtx", DM_ONLY_OPERATION),
    ("AssistantLocalView.reachable", DM_ONLY_OPERATION),
    ("AssistantLocalView.version", DM_ONLY_OPERATION),
    ("AssistantLocalView.toolsSupported", DM_ONLY_OPERATION),
    ("AssistantLocalView.modelReady", DM_ONLY_OPERATION),
    // ADR-161: the model a DM picked, the list compiled in, and the address of their own model
    // server, all on the DM-only module view.
    ("AssistantLocalView.modelId", DM_ONLY_OPERATION),
    ("AssistantLocalView.modelSetByHost", DM_ONLY_OPERATION),
    ("AssistantLocalView.choiceRemoved", DM_ONLY_OPERATION),
    ("AssistantLocalView.remoteUrl", DM_ONLY_OPERATION),
    ("LocalModelOptionView.id", DM_ONLY_OPERATION),
    ("LocalModelOptionView.name", DM_ONLY_OPERATION),
    ("LocalModelOptionView.tag", DM_ONLY_OPERATION),
    ("LocalModelOptionView.downloadBytes", DM_ONLY_OPERATION),
    ("LocalModelOptionView.memoryBytes", DM_ONLY_OPERATION),
    ("LocalModelOptionView.recommended", DM_ONLY_OPERATION),
    ("LocalModelOptionView.retired", DM_ONLY_OPERATION),
    ("LocalModelOptionView.useInstead", DM_ONLY_OPERATION),
    ("LocalModelOptionView.minOllama", DM_ONLY_OPERATION),
    ("LocalModelOptionView.needsNewerOllama", DM_ONLY_OPERATION),
    ("AssistantCloudView.allowed", DM_ONLY_OPERATION),
    ("AssistantCloudView.enabled", DM_ONLY_OPERATION),
    ("AssistantCloudView.keySet", DM_ONLY_OPERATION),
    ("AssistantCloudView.keyHint", DM_ONLY_OPERATION),
    ("AssistantCloudView.model", DM_ONLY_OPERATION),
    ("AssistantCloudView.modelChoices", DM_ONLY_OPERATION),
    ("AssistantCloudView.includeSourcebooks", DM_ONLY_OPERATION),
    ("AssistantCloudView.dailyTokenCeiling", DM_ONLY_OPERATION),
    ("AssistantCloudView.state", ENUM),
    ("AssistantCloudView.budgetTokens", DM_ONLY_OPERATION),
    ("ConversationDetailView.answering", CHAT_OWN),
    ("ConversationView.id", CHAT_OWN),
    ("ConversationView.title", CHAT_OWN),
    ("ConversationView.updatedAt", CHAT_OWN),
    ("MessageView.id", CHAT_OWN),
    ("MessageView.role", ENUM),
    ("MessageView.status", ENUM),
    ("MessageView.text", CHAT_OWN),
    ("MessageView.parts.text", CHAT_OWN),
    ("MessageView.parts.type", ENUM),
    ("MessageView.createdAt", CHAT_OWN),
    ("StepView.tool", ENUM),
    ("StepView.label", CHAT_OWN),
    ("ConfirmView.state", ENUM),
    ("ConfirmView.outcome", ENUM),
    ("ConfirmView.tool", ENUM),
    ("ConfirmView.description", CHAT_CARD),
    ("ConfirmView.label", CHAT_CARD),
    ("ConfirmView.expiresAt", CHAT_CARD),
    ("StepLink.kind", ENUM),
    ("StepLink.id", CHAT_LINK),
    ("PageView.kind", ENUM),
    ("PageLinkView.kind", ENUM),
    ("MentionTargetView.kind", ENUM),
    ("TreeNodeView.kind", ENUM),
    ("SearchHitView.kind", ENUM),
    ("MentionStatusView.status", ENUM),
    ("StillHiddenView.kind", ENUM),
    ("TrashedPageView.kind", ENUM),
    ("DiffLineView.kind", ENUM),
    ("MeView.role", ENUM),
    ("UserAdminView.role", ENUM),
    ("PageDmView.audience", DM_BLOCK),
    ("PageDmView.effectiveAudience", DM_BLOCK),
    ("PageDmView.universeAudience", DM_BLOCK),
    ("PageDmView.parentId", DM_BLOCK),
    ("PageDmView.createdAt", DM_BLOCK),
    ("PageDmView.updatedAt", DM_BLOCK),
    ("PageDmView.createdBy", DM_BLOCK),
    ("PageDmView.updatedBy", DM_BLOCK),
    ("SecretBlockView.id", DM_BLOCK),
    ("SecretBlockView.effectiveAudience", DM_BLOCK),
    ("MentionStatusView.pageId", DM_BLOCK),
    ("StillHiddenView.audience", DM_BLOCK),
    ("StillHiddenView.effectiveAudience", DM_BLOCK),
    ("UniverseDmView.audience", DM_BLOCK),
    ("UniverseDmView.homePageId", DM_BLOCK),
    ("UniverseDmView.createdAt", DM_BLOCK),
    ("UniverseDmView.updatedAt", DM_BLOCK),
    ("RevisionSummaryView.id", DM_ONLY_OPERATION),
    ("RevisionSummaryView.title", DM_ONLY_OPERATION),
    ("RevisionSummaryView.author", DM_ONLY_OPERATION),
    ("RevisionSummaryView.viaTokenName", DM_ONLY_OPERATION),
    ("RevisionSummaryView.createdAt", DM_ONLY_OPERATION),
    ("RevisionSummaryView.updatedAt", DM_ONLY_OPERATION),
    ("RevisionDetailView.id", DM_ONLY_OPERATION),
    ("RevisionDetailView.title", DM_ONLY_OPERATION),
    ("RevisionDetailView.summary", DM_ONLY_OPERATION),
    ("RevisionDetailView.tags", DM_ONLY_OPERATION),
    ("RevisionDetailView.author", DM_ONLY_OPERATION),
    ("RevisionDetailView.viaTokenName", DM_ONLY_OPERATION),
    ("RevisionDetailView.createdAt", DM_ONLY_OPERATION),
    ("RevisionDetailView.updatedAt", DM_ONLY_OPERATION),
    ("DiffLineView.text", DM_ONLY_OPERATION),
    ("TrashedPageView.deletedAt", DM_ONLY_OPERATION),
    ("TrashedPageView.purgeAt", DM_ONLY_OPERATION),
    ("TrashedPageView.deletedBy", DM_ONLY_OPERATION),
    ("TagAdminView.id", DM_ONLY_OPERATION),
    ("MeView.id", ACCOUNT),
    ("MeView.username", ACCOUNT),
    ("UserAdminView.id", ACCOUNT),
    ("UserAdminView.username", ACCOUNT),
    ("UserAdminView.createdAt", ACCOUNT),
    ("UserAdminView.lastSeenAt", ACCOUNT),
    ("InviteView.id", ACCOUNT),
    ("InviteView.createdBy", ACCOUNT),
    ("InviteView.createdAt", ACCOUNT),
    ("InviteView.expiresAt", ACCOUNT),
    // Agent tokens (ADR-144): the caller's own, or for DMs everyone's.
    ("AgentTokenView.id", ACCOUNT),
    ("AgentTokenView.scopes", ENUM),
    ("AgentTokenView.toolSet", ENUM),
    ("AgentTokenView.kind", ENUM),
    // The host an OAuth app the owner approved returns to (ADR-151): from the app's registration,
    // shown only to the token's owner and, in Admin → Modules, to DMs.
    ("AgentTokenView.redirectHost", ACCOUNT),
    ("AgentTokenView.createdAt", ACCOUNT),
    ("AgentTokenView.expiresAt", ACCOUNT),
    ("AgentTokenView.lastUsedAt", ACCOUNT),
    ("AgentTokenView.expired", ACCOUNT),
    ("AgentTokenListView.enabled", ACCOUNT),
    ("AgentAccessView.enabled", ACCOUNT),
    ("AgentTokenOwnerView.id", ACCOUNT),
    ("AgentTokenOwnerView.username", ACCOUNT),
    ("AgentTokenOwnerView.displayName", ACCOUNT),
    // M4.
    ("PageListItemView.kind", ENUM),
    ("PageView.sheet.kind", ENUM),
    ("RelationView.kind", ENUM),
    ("RelationView.direction", ENUM),
    ("ResidentView.kinds", ENUM),
    ("FactView.key", METADATA),
    ("FactView.value.choice.key", DIFFERENTIAL),
    ("PageDmView.relationConflicts", DM_BLOCK),
    ("RelationDmView.audience", DM_BLOCK),
    ("RelationDmView.effectiveAudience", DM_BLOCK),
    ("RelationDmView.containerAudience", DM_BLOCK),
    ("RelationDmView.sourcePageId", DM_BLOCK),
    ("RelationDmView.targetPageId", DM_BLOCK),
    ("RelationDmView.customLabel", DM_BLOCK),
    ("RelationDmView.customInverse", DM_BLOCK),
    ("SlotRef.group", DM_BLOCK),
    ("SlotRef.field", DM_BLOCK),
    ("PageDmView.version", DM_BLOCK),
    ("RelationDmView.version", DM_BLOCK),
    ("RelationDmView.attitudeForward", DM_BLOCK),
    ("RelationDmView.attitudeBackward", DM_BLOCK),
    ("AttitudeView.towardOther", DIFFERENTIAL),
    ("AttitudeView.fromOther", DIFFERENTIAL),
    ("InWorldDate.sortKey", DIFFERENTIAL),
    ("DateParts.year", DIFFERENTIAL),
    ("DateParts.month", DIFFERENTIAL),
    ("DateParts.day", DIFFERENTIAL),
    ("RevisionDetailView.widensAudience", DM_ONLY_OPERATION),
    ("TagAdminView.pages", DM_ONLY_OPERATION),
    ("TagAdminView.playerVisible", DM_ONLY_OPERATION),
    (
        "TagView.playerVisible",
        "only ever sent to DMs; the key denylist in differential.rs checks it",
    ),
    ("UserAdminView.active", ACCOUNT),
    // M5.
    ("AssetView.format", ENUM),
    ("AssetView.width", DM_ONLY_OPERATION),
    ("AssetView.height", DM_ONLY_OPERATION),
    ("AssetView.createdAt", DM_ONLY_OPERATION),
    // M6.
    ("LayerView.kind", ENUM),
    ("LayerView.defaultOn", DIFFERENTIAL),
    ("LayerView.opacity", DIFFERENTIAL),
    ("PinGroupView.color", ENUM),
    ("PinGroupView.icon", ENUM),
    ("PinGroupView.defaultOn", DIFFERENTIAL),
    ("PinView.color", ENUM),
    ("PinView.icon", ENUM),
    ("PinView.showLabel", DIFFERENTIAL),
    ("PinView.x", DIFFERENTIAL),
    ("PinView.y", DIFFERENTIAL),
    ("MapScale.distance", DIFFERENTIAL),
    ("MapViewport.x", DIFFERENTIAL),
    ("MapViewport.y", DIFFERENTIAL),
    ("MapViewport.zoom", DIFFERENTIAL),
    ("MapImageView.format", ENUM),
    ("MapImageView.width", IMAGE_SIZE),
    ("MapImageView.height", IMAGE_SIZE),
    ("MapImageView.nativeZoom", IMAGE_SIZE),
    ("MapImageView.tiled", IMAGE_SIZE),
    ("MapHiddenView.kind", ENUM),
    ("MapHiddenView.audience", DM_BLOCK),
    ("MapHiddenView.effectiveAudience", DM_BLOCK),
    ("MapDmView.audience", DM_BLOCK),
    ("MapDmView.effectiveAudience", DM_BLOCK),
    ("MapDmView.universeAudience", DM_BLOCK),
    ("MapDmView.depictsPageId", DM_BLOCK),
    ("MapDmView.createdAt", DM_BLOCK),
    ("MapDmView.updatedAt", DM_BLOCK),
    ("PendingImageView.id", DM_BLOCK),
    ("PendingImageView.status", DM_BLOCK),
    ("PendingImageView.progress", DM_BLOCK),
    ("PendingImageView.error", DM_BLOCK),
    ("PendingImageView.width", DM_BLOCK),
    ("PendingImageView.height", DM_BLOCK),
    ("PinDmView.audience", DM_BLOCK),
    ("PinDmView.effectiveAudience", DM_BLOCK),
    ("PinDmView.link.page", DM_BLOCK),
    ("PinDmView.link.map", DM_BLOCK),
    ("PinDmView.linkStatus", DM_BLOCK),
    ("SlotDmView.audience", DM_BLOCK),
    ("SlotDmView.effectiveAudience", DM_BLOCK),
    // Areas (ADR-134).
    ("AreaView.color", ENUM),
    ("AreaView.showLabel", DIFFERENTIAL),
    ("AreaView.shape.kind", ENUM),
    ("AreaView.shape.x", DIFFERENTIAL),
    ("AreaView.shape.y", DIFFERENTIAL),
    ("AreaView.shape.width", DIFFERENTIAL),
    ("AreaView.shape.height", DIFFERENTIAL),
    ("AreaView.shape.radius", DIFFERENTIAL),
    ("MapPoint.x", DIFFERENTIAL),
    ("MapPoint.y", DIFFERENTIAL),
    ("AreaDmView.audience", DM_BLOCK),
    ("AreaDmView.effectiveAudience", DM_BLOCK),
    ("AreaDmView.link.page", DM_BLOCK),
    ("AreaDmView.link.map", DM_BLOCK),
    ("AreaDmView.linkStatus", DM_BLOCK),
    // M7.
    ("PageView.updatedAt", VISIBLE_CHANGE),
    ("FeedItemView.updatedAt", VISIBLE_CHANGE),
    ("FeedView.more", DIFFERENTIAL),
    (
        "DashboardItemView.updatedAt",
        "only in the DM's `dashboard`, which players never receive (the key denylist in differential.rs)",
    ),
];

const SLOT_AUDIENCE: &str = "a section's or field's own audience: stripped for players (the key denylist in \
     differential.rs checks it)";
const PLANTED: &str = "a sheet value: canary_sheets.rs plants a sentinel in every field of every kind";

/// Sheet schemas are classified by rule, so a new kind or field needs no entry here: section
/// audiences and field audiences are stripped for players, field values are planted by the
/// metadata-driven canary, and option keys are covered by the invisible-mutation suite.
fn by_rule(property: &str, sections: &BTreeSet<String>) -> Option<&'static str> {
    let (owner, rest) = property.split_once('.')?;
    // The settings screen's facts (ADR-130): only `getInstance`, a DM-only operation, returns them.
    if matches!(owner, "InstanceView" | "StorageView" | "InstanceCounts") {
        return Some(DM_ONLY_OPERATION);
    }
    // The update status (ADR-139, ADR-141): only `getUpdateStatus`, `checkForUpdates` and
    // `installUpdate`, all DM-only, return it. It holds no world content.
    if matches!(
        owner,
        "UpdateStatusView"
            | "UpdateInstallView"
            | "UpdateLastCheckView"
            | "UpdateAvailableView"
            | "UpdateJobView"
            | "UpdateResultView"
    ) {
        return Some(DM_ONLY_OPERATION);
    }
    // The Plothole finder's views (ADR-162): only its DM-only operations return them.
    if owner.starts_with("PlotHole") {
        return Some(DM_ONLY_OPERATION);
    }
    // The Discord recorder's views (ADR-165): only its DM-only operations return them.
    if ["Recorder", "Recording", "LiveRecording", "LiveSpeaker"]
        .iter()
        .any(|name| owner.starts_with(name))
    {
        return Some(DM_ONLY_OPERATION);
    }
    // Transcripts of sessions (ADR-164): only their DM-only operations return them.
    if owner.starts_with("Transcript") || owner == "SpeechModuleView" {
        return Some(DM_ONLY_OPERATION);
    }
    // The Sourcebooks module's views (feature `rag`): only its DM-only operations return them.
    if owner.starts_with("Rag") {
        return Some(DM_ONLY_OPERATION);
    }
    // What the module manager shows of an install (ADR-163), in every build: only the DM-only
    // installer operations return it.
    if owner.starts_with("ModuleInstall")
        || matches!(
            owner,
            "ModulePreflightView"
                | "ModuleComponentView"
                | "ModuleExistingView"
                | "ModuleStoredView"
                | "ListedModuleView"
                | "ListedModulesView"
        )
    {
        return Some(DM_ONLY_OPERATION);
    }
    if rest == "audience" && (sections.contains(owner) || owner.starts_with("Gated")) {
        return Some(SLOT_AUDIENCE);
    }
    if owner.starts_with("Gated") {
        return Some(if rest.ends_with(".key") {
            DIFFERENTIAL
        } else {
            PLANTED
        });
    }
    None
}

/// The section schemas of every sheet (the properties of each `*Sheet` schema).
fn section_schemas(document: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (name, schema) in document["components"]["schemas"].as_object().unwrap() {
        if !name.ends_with("Sheet") {
            continue;
        }
        for property in schema["properties"]
            .as_object()
            .into_iter()
            .flat_map(|p| p.values())
        {
            if let Some(reference) = property.get("$ref").and_then(Value::as_str) {
                out.insert(reference.rsplit('/').next().unwrap().to_owned());
            }
        }
    }
    out
}

use std::collections::BTreeSet;

use serde_json::Value;

fn resolve<'a>(document: &'a Value, schema: &'a Value) -> (&'a Value, Option<String>) {
    match schema.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            let name = reference.rsplit('/').next().unwrap().to_owned();
            (&document["components"]["schemas"][&name], Some(name))
        }
        None => (schema, None),
    }
}

/// Collects `Owner.property` for every string-like, rich-text or audience property reachable from
/// `schema`, descending into referenced object schemas.
fn walk(
    document: &Value,
    schema: &Value,
    owner: &str,
    seen: &mut BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    let (schema, name) = resolve(document, schema);
    // Rich text and audiences are leaves: they are content (or DM-only data) as a whole.
    if name
        .as_deref()
        .is_some_and(|name| matches!(name, "RichTextDoc" | "Audience"))
    {
        out.insert(owner.to_owned());
        return;
    }
    for key in ["oneOf", "anyOf", "allOf"] {
        if let Some(variants) = schema.get(key).and_then(Value::as_array) {
            for variant in variants {
                walk(document, variant, owner, seen, out);
            }
        }
    }
    if let Some(items) = schema.get("items") {
        walk(document, items, owner, seen, out);
    }
    let types: Vec<&str> = match schema.get("type") {
        Some(Value::String(kind)) => vec![kind.as_str()],
        Some(Value::Array(kinds)) => kinds.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if ["string", "integer", "number", "boolean"]
        .iter()
        .any(|kind| types.contains(kind))
    {
        out.insert(owner.to_owned());
    }
    if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
        // Each named object schema is walked once; its properties are named after it.
        if let Some(name) = &name
            && !seen.insert(name.clone())
        {
            return;
        }
        let object = name.as_deref().unwrap_or(owner);
        for (property, value) in properties {
            walk(document, value, &format!("{object}.{property}"), seen, out);
        }
    }
}

#[test]
fn every_response_string_is_covered_by_a_sentinel_or_declared_harmless() {
    let document = serde_json::to_value(openapi::document()).unwrap();
    let mut found = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for (_, item) in document["paths"].as_object().unwrap() {
        let Some(get) = item.get("get") else { continue };
        if !covered(get["operationId"].as_str().unwrap()) {
            continue;
        }
        let schema = &get["responses"]["200"]["content"]["application/json"]["schema"];
        walk(&document, schema, "response", &mut seen, &mut found);
    }
    let classified: BTreeSet<String> = SENTINEL_SLOTS
        .iter()
        .map(|slot| (*slot).to_owned())
        .chain(NOT_HIDEABLE.iter().map(|(slot, _)| (*slot).to_owned()))
        .collect();
    let sections = section_schemas(&document);
    let unclassified: Vec<&String> = found
        .difference(&classified)
        .filter(|property| by_rule(property, &sections).is_none())
        .collect();
    let stale: Vec<&String> = classified.difference(&found).collect();
    assert!(
        unclassified.is_empty(),
        "response properties with no sentinel and no harmless reason (plant a sentinel in \
         tests/common/canary.rs and list it in SENTINEL_SLOTS, or explain it in NOT_HIDEABLE): {unclassified:#?}"
    );
    assert!(
        stale.is_empty(),
        "classified properties that no longer exist: {stale:#?}"
    );
}

/// Every MCP tool in the agent registry must be called by the canary sweep (`tests/canary_mcp.rs`),
/// with every argument it takes and every value of its enumerated arguments. Adding a tool, an
/// argument or an option fails this until the sweep in `tests/common/canary_mcp.rs` exercises it.
#[test]
fn every_mcp_tool_argument_and_option_is_swept() {
    let one = Uuid::now_v7();
    let sweep = Sweep {
        ids: vec![one],
        seeds: vec![one],
        universes: vec![one],
        terms: vec!["zq".to_owned()],
        filters: vec!["npc".to_owned()],
        write: WriteTargets {
            dm_universe: one,
            dm_page: one,
            open_page: one,
        },
    };
    // Read tools are swept with read tokens; tools that change the wiki are swept by the write
    // sweep, which runs as a DM token that may write (ADR-146).
    let mut read_arguments: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut write_arguments: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (calls, writes) in [
        (requests(&sweep), false),
        (write_requests(&sweep), true),
        (publish_requests(), true),
    ] {
        let into = if writes {
            &mut write_arguments
        } else {
            &mut read_arguments
        };
        for call in calls {
            if let (Some(tool), Some(args)) = (&call.tool, call.arguments()) {
                into.entry(tool.clone())
                    .or_default()
                    .push(Value::Object(args.clone()));
            }
        }
    }
    let mut problems = Vec::new();
    for def in agent::tool_defs() {
        let arguments = if def.writes() {
            &write_arguments
        } else {
            &read_arguments
        };
        let Some(calls) = arguments.get(def.name) else {
            problems.push(format!("the sweep never calls {}", def.name));
            continue;
        };
        let schema = def.input_schema(Role::Dm);
        let properties = schema["properties"].as_object().unwrap();
        for (name, property) in properties {
            if name == "viewAs" {
                continue;
            }
            let used: Vec<&Value> = calls.iter().filter_map(|call| call.get(name)).collect();
            if used.is_empty() {
                problems.push(format!("{}: the sweep never passes {name}", def.name));
                continue;
            }
            let options = property
                .get("enum")
                .or_else(|| property["items"].get("enum"))
                .and_then(Value::as_array);
            // An object argument's own enumerations (audience.kind).
            if let Some(inner) = property["properties"].as_object() {
                for (inner_name, inner_property) in inner {
                    for option in inner_property["enum"].as_array().into_iter().flatten() {
                        let seen = used.iter().any(|value| value[inner_name] == *option);
                        if !seen {
                            problems.push(format!(
                                "{}: the sweep never passes {name}.{inner_name} = {option}",
                                def.name
                            ));
                        }
                    }
                }
            }
            for option in options.into_iter().flatten() {
                let seen = used.iter().any(|value| {
                    *value == option || value.as_array().is_some_and(|items| items.contains(option))
                });
                if !seen {
                    problems.push(format!("{}: the sweep never passes {name} = {option}", def.name));
                }
            }
        }
    }
    // Every resource template the endpoint advertises is read by the sweep.
    let templates = loreforge_server::mcp::RESOURCE_TEMPLATES;
    assert!(templates.len() >= 2, "{templates:?}");
    for template in templates {
        let prefix = template.split('{').next().unwrap();
        let read = requests(&sweep).iter().any(|call| {
            call.method == "resources/read"
                && call.params["uri"]
                    .as_str()
                    .is_some_and(|uri| uri.starts_with(prefix) && uri.len() > prefix.len())
        });
        if !read {
            problems.push(format!("the sweep never reads {template}"));
        }
    }
    let known: BTreeSet<&str> = agent::tool_defs().iter().map(|def| def.name).collect();
    assert!(known.len() >= 12, "the registry shrank: {known:?}");
    assert!(problems.is_empty(), "{problems:#?}");
}

/// Every Sourcebooks tool (ADR-154) is called by the hand-written table in `tests/common/rag_fake.rs`
/// with every property it takes and with both bounds of every length and range its schema declares.
/// These tools are not in `tool_defs()`, so the guard above never sees them.
#[cfg(feature = "rag")]
#[test]
fn every_sourcebooks_tool_argument_and_option_is_swept() {
    let calls = common::rag_fake::sourcebooks_calls();
    let mut problems = Vec::new();
    let defs = agent::module_tool_defs();
    assert_eq!(
        defs.len(),
        3,
        "a new Sourcebooks tool needs a row in sourcebooks_calls()"
    );
    for def in defs {
        let rows: Vec<&Value> = calls
            .iter()
            .filter(|(name, _)| *name == def.name)
            .map(|(_, args)| args)
            .collect();
        if rows.is_empty() {
            problems.push(format!("the sweep never calls {}", def.name));
            continue;
        }
        let schema = def.input_schema(Role::Dm);
        for (name, property) in schema["properties"].as_object().unwrap() {
            let used: Vec<&Value> = rows.iter().filter_map(|row| row.get(name)).collect();
            if used.is_empty() {
                problems.push(format!("{}: the sweep never passes {name}", def.name));
                continue;
            }
            let size = |value: &Value| -> Option<i64> {
                value
                    .as_str()
                    .map(|s| i64::try_from(s.chars().count()).unwrap())
                    .or_else(|| value.as_i64())
            };
            let (low, high) = if property["type"] == "string" {
                (&property["minLength"], &property["maxLength"])
            } else {
                (&property["minimum"], &property["maximum"])
            };
            for (label, bound) in [("lower", low), ("upper", high)] {
                if let Some(bound) = bound.as_i64()
                    && !used.iter().any(|value| size(value) == Some(bound))
                {
                    problems.push(format!("{}: {name} never at its {label} bound {bound}", def.name));
                }
            }
            for option in property["enum"].as_array().into_iter().flatten() {
                if !used.contains(&option) {
                    problems.push(format!("{}: {name} never {option}", def.name));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}
