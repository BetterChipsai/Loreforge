//! Fail-closed guard for the leak canary (SPEC §11).
//!
//! Every GET operation in the OpenAPI document must be listed here as non-content (its reply type is
//! in `NON_CONTENT_TYPES`) or as covered by the leak-canary fixtures in `tests/canary.rs`. Adding a
//! GET endpoint therefore fails CI until someone decides which it is and, for content, plants
//! sentinels in every slot it can return.

#![allow(clippy::unwrap_used)]

use loreforge_domain::visibility::NON_CONTENT_TYPES;
use loreforge_server::openapi;

/// GET operations whose successful reply is a non-content type.
const NON_CONTENT_OPERATIONS: &[&str] = &["getHealth", "getSetupStatus"];

/// GET operations whose data slots carry sentinels in `tests/canary.rs`.
const CANARY_COVERED_OPERATIONS: &[&str] = &[
    "getMe",
    "listUsers",
    "listInvites",
    "listUniverses",
    "getUniverse",
    "getPageTree",
    "getPage",
    "searchPages",
    "listRevisions",
    "getRevision",
    "listTrash",
    "listTags",
];

#[test]
fn every_get_operation_is_classified() {
    let document = serde_json::to_value(openapi::document()).unwrap();
    let paths = document["paths"].as_object().unwrap();
    let mut unclassified = Vec::new();
    for (path, item) in paths {
        if let Some(get) = item.get("get") {
            let id = get["operationId"].as_str().unwrap_or(path);
            if !NON_CONTENT_OPERATIONS.contains(&id) && !CANARY_COVERED_OPERATIONS.contains(&id) {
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
];

const DM_BLOCK: &str = "inside the DM-only `dm` block; differential.rs checks players never receive it";
const DM_ONLY_OPERATION: &str = "only returned by DM-only operations, which answer players with 403";
const ENUM: &str = "an enum value, never world content";
const ACCOUNT: &str = "account data of the caller or, for DMs, of all accounts (M2 canary)";

/// Response properties that can't hold hidden world content, with the reason.
const NOT_HIDEABLE: &[(&str, &str)] = &[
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
    ("RevisionSummaryView.createdAt", DM_ONLY_OPERATION),
    ("RevisionSummaryView.updatedAt", DM_ONLY_OPERATION),
    ("RevisionDetailView.id", DM_ONLY_OPERATION),
    ("RevisionDetailView.title", DM_ONLY_OPERATION),
    ("RevisionDetailView.summary", DM_ONLY_OPERATION),
    ("RevisionDetailView.tags", DM_ONLY_OPERATION),
    ("RevisionDetailView.author", DM_ONLY_OPERATION),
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
];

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
    if types.contains(&"string") {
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
        if !CANARY_COVERED_OPERATIONS.contains(&get["operationId"].as_str().unwrap()) {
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
    let unclassified: Vec<&String> = found.difference(&classified).collect();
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
