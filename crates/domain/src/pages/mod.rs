//! Pages (SPEC §5.1): input rules, records, visibility and projection.
//!
//! A page's effective audience is its own audience narrowed by its universe's (INV-3). A trashed
//! page is hidden from everyone, DMs included, outside the trash view (SPEC §5.1).

mod content;
mod lists;
mod markdown;
mod no_widen;
mod revisions;
mod search;
mod tree;
mod views;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

pub use content::{ContentContext, PageContent, SNIPPET_END, SNIPPET_START, SearchDocument, project_content};
pub use lists::{ListCandidate, ListFilter, PageListItemView, project_page_list};
pub(crate) use markdown::{escape_lines, map_mention, mention};
pub use markdown::{
    page_list_markdown, page_markdown, page_markdown_in_order, page_markdown_with, search_markdown,
    snippet_markdown, tree_markdown, universes_markdown,
};
pub use no_widen::{
    LivePart, WidenCheck, WidenKind, audience_widens, doc_widening, live_page_changes, live_part_changes,
    live_relation_changes, merge_preserving,
};
pub use revisions::{
    DiffKind, DiffLineView, RevisionDetailView, RevisionRecord, RevisionSnapshot, RevisionSummaryView,
    diff_snapshots, project_revision, project_revisions, restore_widens, restore_widens_relations,
};
pub use search::{
    SearchCandidate, SearchHitView, TextHitCandidate, match_expression, project_full_search, project_search,
};
pub use tree::{PageNode, PageTree};
pub(crate) use views::excerpt;
pub use views::{
    AccountLinkView, BacklinkCandidate, DerivedView, HiddenKind, MentionCandidate, MentionStatus,
    MentionStatusView, MentionTargetView, PageContext, PageDmView, PageLinkView, PageView, ResidentView,
    SecretBlockView, SessionCandidate, SessionLinkView, StillHiddenView, TagAdminView, TagView,
    TrashedPageView, TreeNodeView, UniverseLinkView, project_page, project_tag, project_tags, project_trash,
    project_tree, resident_kinds,
};

use crate::audience::Audience;
use crate::richtext::Doc;
use crate::viewer::Viewer;

/// The kinds of page (SPEC §5.1). Every kind but the generic article has a typed sheet (§6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum PageKind {
    Generic,
    Character,
    Region,
    Site,
    SessionLog,
}

impl PageKind {
    pub const ALL: [Self; 5] = [
        Self::Generic,
        Self::Character,
        Self::Region,
        Self::Site,
        Self::SessionLog,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::Character => "character",
            Self::Region => "region",
            Self::Site => "site",
            Self::SessionLog => "sessionLog",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// Containment rules (SPEC §5.1): Region → Region; Site → Region or Site; Generic → Generic.
    /// Characters and session logs have no parent: they connect through relations.
    pub const fn allows_parent(self, parent: Self) -> bool {
        matches!(
            (self, parent),
            (Self::Generic, Self::Generic)
                | (Self::Region, Self::Region)
                | (Self::Site, Self::Region | Self::Site)
        )
    }
}

/// Why a content input was rejected. Each variant maps to a stable error code and request field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ContentInputError {
    #[error("titles are 1–200 characters")]
    InvalidTitle,
    #[error("summaries are at most 300 characters")]
    InvalidSummary,
    #[error("tags are 1–40 characters")]
    InvalidTag,
    #[error("universe names are 1–100 characters")]
    InvalidUniverseName,
    #[error("image descriptions are at most 500 characters on one line")]
    InvalidImage,
}

impl ContentInputError {
    pub const ALL: [Self; 5] = [
        Self::InvalidTitle,
        Self::InvalidSummary,
        Self::InvalidTag,
        Self::InvalidUniverseName,
        Self::InvalidImage,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidTitle => "invalid_title",
            Self::InvalidSummary => "invalid_summary",
            Self::InvalidTag => "invalid_tag",
            Self::InvalidUniverseName => "invalid_universe_name",
            Self::InvalidImage => "invalid_image",
        }
    }

    pub const fn field(self) -> &'static str {
        match self {
            Self::InvalidTitle => "title",
            Self::InvalidSummary => "summary",
            Self::InvalidTag => "tags",
            Self::InvalidUniverseName => "name",
            Self::InvalidImage => "image",
        }
    }
}

/// Collapses runs of whitespace (including newlines) to single spaces and trims the ends.
fn collapse(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn bounded(raw: &str, max: usize, error: ContentInputError) -> Result<String, ContentInputError> {
    let value = collapse(raw);
    let length = value.chars().count();
    if (1..=max).contains(&length) && !value.chars().any(char::is_control) {
        Ok(value)
    } else {
        Err(error)
    }
}

/// A page title: 1–200 characters on one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Title(String);

impl Title {
    pub fn parse(raw: &str) -> Result<Self, ContentInputError> {
        bounded(raw, 200, ContentInputError::InvalidTitle).map(Self)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

/// A page summary (SPEC §5.1): at most 300 characters, shown in previews and pin hovers. Blank
/// input means "no summary".
pub fn parse_summary(raw: Option<&str>) -> Result<Option<String>, ContentInputError> {
    let Some(raw) = raw else { return Ok(None) };
    let value = collapse(raw);
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > 300 || value.chars().any(char::is_control) {
        return Err(ContentInputError::InvalidSummary);
    }
    Ok(Some(value))
}

/// A page's image (SPEC §5.1 "portrait/cover image"): a character's portrait, a cover for other
/// kinds. It has no audience of its own: whoever sees the page sees it, like the summary (ADR-105).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageImage {
    pub asset_id: Uuid,
    /// Read out in place of the image. Absent: the page's title stands in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
}

impl PageImage {
    /// An image for a page, its description on one line of at most 500 characters (blank: none).
    pub fn parse(asset_id: Uuid, alt: Option<&str>) -> Result<Self, ContentInputError> {
        let alt = alt.map(collapse).filter(|alt| !alt.is_empty());
        if alt
            .as_ref()
            .is_some_and(|alt| alt.chars().count() > 500 || alt.chars().any(char::is_control))
        {
            return Err(ContentInputError::InvalidImage);
        }
        Ok(Self { asset_id, alt })
    }
}

/// A tag name. Tags are matched case-insensitively by [`TagName::key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagName(String);

impl TagName {
    pub fn parse(raw: &str) -> Result<Self, ContentInputError> {
        bounded(raw, 40, ContentInputError::InvalidTag).map(Self)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The case-insensitive identity of the tag.
    pub fn key(&self) -> String {
        self.0.to_lowercase()
    }
}

/// A universe name: 1–100 characters on one line.
pub fn parse_universe_name(raw: &str) -> Result<String, ContentInputError> {
    bounded(raw, 100, ContentInputError::InvalidUniverseName)
}

/// The cosmetic URL slug for a title (`/p/{id}/{slug}`; lookup is by id only).
pub fn slugify(title: &str) -> String {
    let ascii = deunicode::deunicode(title).to_lowercase();
    let mut slug = String::with_capacity(ascii.len());
    for c in ascii.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(80).collect();
    let slug = slug.trim_end_matches('-').to_owned();
    if slug.is_empty() { "page".to_owned() } else { slug }
}

/// A tag attached to a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRecord {
    pub id: Uuid,
    pub name: String,
    /// Tags are DM organization unless marked player-visible (SPEC §5.1).
    pub player_visible: bool,
}

/// A page as loaded by the server.
#[derive(Debug, Clone)]
pub struct PageRecord {
    pub id: Uuid,
    pub universe_id: Uuid,
    pub kind: PageKind,
    pub title: String,
    pub slug: String,
    pub summary: Option<String>,
    pub image: Option<PageImage>,
    pub parent_id: Option<Uuid>,
    pub audience: Audience,
    pub body: Doc,
    /// The kind's sheet (`None` for generic articles).
    pub sheet: Option<crate::kinds::Sheet>,
    pub tags: Vec<TagRecord>,
    pub version: i64,
    pub created_at: OffsetDateTime,
    pub created_by: Option<Uuid>,
    pub updated_at: OffsetDateTime,
    pub updated_by: Option<Uuid>,
    pub deleted: bool,
}

/// The effective audience of a page: its own, narrowed by its universe (INV-3).
pub fn effective_audience(universe: &Audience, page: &Audience) -> Audience {
    page.intersect(universe)
}

/// Whether `viewer` may see a page outside the trash view.
pub fn page_visible(viewer: &Viewer, universe: &Audience, page: &Audience, deleted: bool) -> bool {
    !deleted && effective_audience(universe, page).admits(viewer)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
