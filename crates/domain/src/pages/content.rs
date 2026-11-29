//! A page's own content as one viewer sees it (SPEC §7): what the per-viewer projection hash covers
//! and what that viewer's search document holds.
//!
//! It comes from the same projection as the page view ([`super::views`]), minus everything that
//! is derived from other pages (tree, backlinks, mention previews, derived lists, account names,
//! map links), so an edit the viewer can't see never changes it (INV-8, ADR-116). A relation counts
//! by its own content and the other page's id, not that page's title: renaming a page changes the
//! pages related to it only where they show the title, which a page view rebuilds on every read.

use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::views::{Targets, own_content};
use super::{MentionCandidate, PageImage, PageKind, PageRecord, effective_audience, page_visible};
use crate::audience::Audience;
use crate::dates::InWorldDate;
use crate::kinds::Sheet;
use crate::labels;
use crate::maps::MapCandidate;
use crate::relations::{AttitudeView, Direction, RelationCandidate, RelationKind, RelationNotes};
use crate::richtext::{Doc, extract_text_units};
use crate::viewer::Viewer;

/// Everything around a page that its own content depends on.
pub struct ContentContext<'a> {
    pub universe_audience: &'a Audience,
    /// Mentioned pages (body and sheet) that exist, in or out of the trash.
    pub mentions: &'a [MentionCandidate],
    /// Every relation with the page at either end.
    pub relations: &'a [RelationCandidate],
    /// Maps named in the sheet's map fields that exist.
    pub map_refs: &'a [MapCandidate],
}

/// A relation as it counts for the page's content: what the viewer sees of it from this page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ContentRelation {
    id: Uuid,
    kind: RelationKind,
    direction: Direction,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    other: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    descriptor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attitude: Option<AttitudeView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    since: Option<InWorldDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    until: Option<InWorldDate>,
    #[serde(skip_serializing_if = "crate::fields::section_is_empty")]
    notes: RelationNotes,
}

/// The page's own content for one viewer. It never leaves the server: only its hash and its
/// search document are stored, per viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageContent {
    kind: PageKind,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<PageImage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<Doc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sheet: Option<Sheet>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    /// By id, so the order doesn't depend on other pages' titles.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    relations: Vec<ContentRelation>,
}

/// What a viewer's full-text table holds for one page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchDocument {
    pub title: String,
    /// Summary, image description, body, sheet and relation text, one unit per line.
    pub body: String,
}

/// The page's own content as `viewer` sees it; `None` when the viewer may not see the page (or
/// it is in the trash), in which case nothing may be stored for them.
pub fn project_content(viewer: &Viewer, page: &PageRecord, ctx: &ContentContext<'_>) -> Option<PageContent> {
    if !page_visible(viewer, ctx.universe_audience, &page.audience, page.deleted) {
        return None;
    }
    let page_audience = effective_audience(ctx.universe_audience, &page.audience);
    let targets = Targets::new(viewer, ctx.mentions, ctx.map_refs);
    let own = own_content(viewer, page, &page_audience, &targets, ctx.relations);
    let mut relations: Vec<ContentRelation> = own
        .relations
        .into_iter()
        .map(|relation| ContentRelation {
            id: relation.id,
            kind: relation.kind,
            direction: relation.direction,
            label: relation.label,
            other: relation.other.id,
            descriptor: relation.descriptor,
            attitude: relation.attitude,
            since: relation.since,
            until: relation.until,
            notes: relation.notes,
        })
        .collect();
    relations.sort_by_key(|relation| relation.id);
    Some(PageContent {
        kind: page.kind,
        title: page.title.clone(),
        summary: page.summary.clone(),
        image: page.image.clone(),
        body: (!own.body.is_blank()).then_some(own.body),
        sheet: own.sheet,
        tags: own.tags.into_iter().map(|tag| tag.name).collect(),
        relations,
    })
}

/// The start of a map list in a sheet's `mainMap` field, as serde_json writes it.
const MAP_LIST: &[u8] = br#""mainMap":{"value":["#;

/// The canonical form the page hash covers (ADR-137): the serialization with every `mainMap` list
/// of exactly one map written as that map's bare id, `"mainMap":{"value":["<id>"]` as
/// `"mainMap":{"value":"<id>"`. That is how a page with one main map serialized before the field
/// took a list (stored sheet format 1), so the hashes stored then still match and no viewer sees
/// such a page as new or updated. The form is permanent: dropping it would re-stamp every page
/// with one main map once, for every viewer who sees the map.
///
/// The rewrite is exact and injective, so equal canonical bytes still mean equal content:
/// - The pattern only occurs where it means a `mainMap` key: serde_json escapes every `"` inside a
///   string, and `"mainMap":` can only be an object key. Only sheets have that key (field keys
///   are static, and rich text keeps only allowlisted attributes).
/// - A list is rewritten only when it holds one id, checked as a 36-byte hyphenated UUID, so
///   empty, longer or unexpected lists are copied unchanged.
/// - Content never holds a bare id there any more, so every `"mainMap":{"value":"` in the output
///   comes from the rewrite, and putting the brackets back recovers the input.
fn canonical(json: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(json.len());
    let mut rest = json;
    while let Some(at) = rest.windows(MAP_LIST.len()).position(|window| window == MAP_LIST) {
        let (head, tail) = rest.split_at(at + MAP_LIST.len());
        // After the `[`, a list of one id is `"`, the 36 bytes of the id, `"` and `]`.
        match (head.split_last(), tail.split_at_checked(39)) {
            (Some((b'[', key)), Some(([b'"', id @ .., b'"', b']'], after)))
                if Uuid::try_parse_ascii(id).is_ok() =>
            {
                out.extend_from_slice(key);
                out.push(b'"');
                out.extend_from_slice(id);
                out.push(b'"');
                rest = after;
            }
            _ => {
                out.extend_from_slice(head);
                rest = tail;
            }
        }
    }
    out.extend_from_slice(rest);
    out
}

/// The private-use characters the search wraps matched words in (SPEC §7 snippets). They are
/// stripped from indexed text, so a marker in a snippet always comes from the search itself.
pub const SNIPPET_START: char = '\u{E000}';
pub const SNIPPET_END: char = '\u{E001}';

fn indexable(text: &str) -> String {
    text.replace([SNIPPET_START, SNIPPET_END], " ")
}

impl PageContent {
    /// SHA-256 of the canonical form of the serialization ([`canonical`]): equal content, equal
    /// hash.
    pub fn hash(&self) -> [u8; 32] {
        let bytes = serde_json::to_vec(self).expect("page content serializes");
        Sha256::digest(canonical(&bytes)).into()
    }

    /// The text the viewer can find the page by: the title, and the summary, the image's
    /// description, the body, the sheet and the relations, all as this viewer sees them. Chosen
    /// options and relation kinds count by their English and German names (ADR-124).
    pub fn search_document(&self) -> SearchDocument {
        let mut lines: Vec<String> = Vec::new();
        lines.extend(self.summary.iter().cloned());
        lines.extend(self.image.as_ref().and_then(|image| image.alt.clone()));
        if let Some(body) = &self.body {
            lines.extend(extract_text_units(body));
        }
        if let Some(sheet) = &self.sheet {
            lines.extend(sheet.text_units());
            for (field, option) in sheet.chosen_options() {
                lines.extend(
                    labels::option_labels(self.kind, field, &option)
                        .into_iter()
                        .map(str::to_owned),
                );
            }
        }
        for relation in &self.relations {
            lines.extend(
                labels::relation_labels(relation.kind, relation.direction)
                    .into_iter()
                    .map(str::to_owned),
            );
            lines.extend(relation.label.iter().cloned());
            lines.extend(relation.descriptor.iter().cloned());
            for date in relation.since.iter().chain(&relation.until) {
                lines.push(date.display.clone());
            }
            lines.extend(
                crate::fields::SectionFields::slots(&relation.notes)
                    .into_iter()
                    .flat_map(|slot| slot.text_units()),
            );
        }
        let body: Vec<String> = lines
            .iter()
            .map(|line| line.trim())
            .filter(|line| !line.is_empty())
            .map(indexable)
            .collect();
        SearchDocument {
            title: indexable(&self.title),
            body: body.join("\n"),
        }
    }
}
