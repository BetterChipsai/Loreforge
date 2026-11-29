//! Page views and their projectors (INV-2, INV-4, INV-5, INV-8).
//!
//! Hidden and empty slots are omitted alike (ADR-017). DM-only facts (version, audiences,
//! timestamps, authors, secret-block, mention and relation diagnostics) travel in the separate
//! `dm` block, which is only ever filled for a DM viewer (ADR-015).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use super::tree::{PageNode, PageTree};
use super::{PageImage, PageKind, PageRecord, effective_audience, page_visible};
use crate::accounts::NotPermitted;
use crate::audience::Audience;
use crate::fields::SectionFields;
use crate::kinds::Sheet;
use crate::maps::{
    AreaPlacementView, MapCandidate, MapLinkView, PinPlacementView, PlacementCandidate, map_visible,
    project_area_placements, project_placements, visible_map_links,
};
use crate::relations::{
    RelationCandidate, RelationKind, RelationNotes, RelationView, project_relation, sort_relations,
};
use crate::richtext::{self, Doc, MentionVisibility, extract_refs, extract_text_units, mentioned_pages};
use crate::sheets::{SlotRef, merge_refs};
use crate::universes::UniverseRecord;
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// A link to a page the viewer can see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageLinkView {
    pub id: Uuid,
    pub title: String,
    pub slug: String,
    pub kind: PageKind,
}

impl PageLinkView {
    pub fn from_node(node: &PageNode) -> Self {
        Self {
            id: node.id,
            title: node.title.clone(),
            slug: node.slug.clone(),
            kind: node.kind,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UniverseLinkView {
    pub id: Uuid,
    pub name: String,
}

/// A tag. `playerVisible` is only sent to DMs; players only ever receive player-visible tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TagView {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_visible: Option<bool>,
}

/// A mentioned page the viewer can see, for hover previews (SPEC §5.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MentionTargetView {
    pub id: Uuid,
    pub title: String,
    pub slug: String,
    pub kind: PageKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The page's image, for the preview card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<PageImage>,
}

/// How a mention's target looks from the DM's side (ADR-020).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum MentionStatus {
    /// Everyone who can see the mention can see the target.
    Ok,
    /// Some viewers of the mention can't see the target; for them it renders as plain text.
    Narrower,
    /// The target is in the trash.
    Deleted,
    /// The target doesn't exist (any more).
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MentionStatusView {
    pub page_id: Uuid,
    pub status: MentionStatus,
}

/// A secret block's effective audience, for the editor's indicator (INV-3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SecretBlockView {
    pub id: Uuid,
    /// The sheet field holding the block; absent for the page body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<SlotRef>,
    pub effective_audience: Audience,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum HiddenKind {
    Page,
    SecretBlock,
    Section,
    Field,
    Relation,
    RelationNote,
}

/// An element of the page that not every player can see yet (the DM's "Still hidden" list).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct StillHiddenView {
    pub kind: HiddenKind,
    /// The page's, secret block's or relation's id.
    pub id: Uuid,
    /// Where in the sheet (sections, fields, their secret blocks) or in a relation's notes
    /// (`group` = "notes").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<SlotRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The start of the hidden text, to recognize it by.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    /// The audience set on the element itself. When it is already all players, a container
    /// (the universe, the page or a section) is what hides it.
    pub audience: Audience,
    pub effective_audience: Audience,
}

/// What only DMs see about a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageDmView {
    /// For optimistic concurrency: send it back with every change (409 when stale).
    pub version: i64,
    pub audience: Audience,
    /// The page's audience narrowed by its universe's.
    pub effective_audience: Audience,
    pub universe_audience: Audience,
    /// The stored parent, even if players can't see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_by: Option<String>,
    pub secret_blocks: Vec<SecretBlockView>,
    pub mentions: Vec<MentionStatusView>,
    pub still_hidden: Vec<StillHiddenView>,
    /// Relations beyond their kind's limit (e.g. two birthplaces after a restore from the trash);
    /// never resolved silently.
    pub relation_conflicts: Vec<Uuid>,
}

/// A player account named in a visible sheet field (SPEC §6.1, §6.4), by display name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AccountLinkView {
    pub id: Uuid,
    pub display_name: String,
}

/// A session log listed on a page it concerns (SPEC §6.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SessionLinkView {
    pub page: PageLinkView,
    /// The session number, when the viewer may see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<i64>,
}

/// A character tied to a place or somewhere below it (SPEC §6.2 "notable characters", §6.3
/// "characters here").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ResidentView {
    pub character: PageLinkView,
    /// This page, or the page below it the relation points at.
    pub place: PageLinkView,
    pub kinds: Vec<RelationKind>,
}

/// Lists derived from what the viewer can see (SPEC §6: family, sessions, characters here…).
/// Family is read from `relations` directly.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DerivedView {
    /// Session logs mentioning or featuring the page, by number.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<SessionLinkView>,
    /// Regions and sites: characters born, living, currently or working here or below.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub residents: Vec<ResidentView>,
    /// Maps depicting the page (SPEC §8 "depicts"), by title.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub maps: Vec<MapLinkView>,
    /// Visible pins linking to the page ("On maps"), by map and label.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<PinPlacementView>,
    /// Visible areas linking to the page ("On maps"), by map and label.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<AreaPlacementView>,
}

impl DerivedView {
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
            && self.residents.is_empty()
            && self.maps.is_empty()
            && self.pins.is_empty()
            && self.areas.is_empty()
    }
}

/// A page as one viewer may see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PageView {
    pub id: Uuid,
    pub universe: UniverseLinkView,
    pub kind: PageKind,
    pub title: String,
    pub slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The page's image: a portrait or cover, seen by everyone who sees the page (ADR-105).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<PageImage>,
    /// When what this viewer can see of the page last changed (SPEC §7): edits the viewer can't
    /// see never move it. Absent until the page's derived state is built for the viewer.
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "time::serde::rfc3339::option"
    )]
    pub updated_at: Option<OffsetDateTime>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Doc>,
    /// The kind's sheet, with only what the viewer may see.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet: Option<Sheet>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<TagView>,
    /// Visible ancestors, root first (breadcrumbs).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ancestors: Vec<PageLinkView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<PageLinkView>,
    /// Pages that mention this one where the viewer can see the mention ("Referenced by").
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub backlinks: Vec<PageLinkView>,
    /// The pages mentioned in the visible body and sheet that the viewer can see, for previews.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<MentionTargetView>,
    /// Visible relations, from this page's side.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub relations: Vec<RelationView>,
    #[serde(skip_serializing_if = "DerivedView::is_empty")]
    pub derived: DerivedView,
    /// Accounts named in visible account fields.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<AccountLinkView>,
    /// Maps named in visible map fields.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub maps: Vec<MapLinkView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dm: Option<PageDmView>,
}

/// A page that mentions the projected page, as a candidate backlink.
#[derive(Debug, Clone)]
pub struct BacklinkCandidate {
    pub source: PageNode,
    pub universe_audience: Audience,
    /// The slot-local audience of the mention inside the source (ADR-019).
    pub slot: Option<Audience>,
}

/// A page mentioned in the projected page's body or sheet.
#[derive(Debug, Clone)]
pub struct MentionCandidate {
    pub node: PageNode,
    pub universe_audience: Audience,
    pub summary: Option<String>,
    pub image: Option<PageImage>,
}

/// A session log that mentions the projected page, or might feature it through a relation.
#[derive(Debug, Clone)]
pub struct SessionCandidate {
    pub node: PageNode,
    pub universe_audience: Audience,
    /// The session's sheet (for its number, as each viewer may see it).
    pub sheet: Option<Sheet>,
    /// The slot-local audience of its mention of the page, if it mentions it (ADR-019).
    pub mention: Option<Option<Audience>>,
}

/// Everything around a page that its view needs. The tree must be built for the same viewer and
/// universe; the projector refuses it otherwise.
pub struct PageContext<'a> {
    pub universe: &'a UniverseRecord,
    pub tree: &'a PageTree,
    pub backlinks: &'a [BacklinkCandidate],
    /// Mentioned pages (body and sheet) that exist, in or out of the trash.
    pub mentions: &'a [MentionCandidate],
    /// Every relation with the page at either end.
    pub relations: &'a [RelationCandidate],
    /// Place relations ([`resident_kinds`]) pointing at the page or at pages stored below it.
    pub residents: &'a [RelationCandidate],
    /// Session logs mentioning the page, and those at the other end of its relations.
    pub sessions: &'a [SessionCandidate],
    /// Display names of accounts: authors, and accounts named in the sheet.
    pub names: &'a HashMap<Uuid, String>,
    /// Maps depicting the page.
    pub depicting: &'a [MapCandidate],
    /// Pins linking to the page.
    pub placements: &'a [PlacementCandidate],
    /// Areas linking to the page.
    pub area_placements: &'a [PlacementCandidate],
    /// Maps named in the sheet's map fields that exist.
    pub map_refs: &'a [MapCandidate],
    /// When what this viewer can see of the page last changed (its `visible_changed_at`), if the
    /// page's derived state is built for the viewer.
    pub changed_at: Option<OffsetDateTime>,
}

/// Visibility of the pages and maps a page's content names, for one viewer.
pub(super) struct Targets {
    pages: HashMap<Uuid, bool>,
    maps: HashMap<Uuid, bool>,
}

impl Targets {
    /// Which mentioned pages (live, not trashed) and named maps `viewer` may see.
    pub(super) fn new(viewer: &Viewer, mentions: &[MentionCandidate], map_refs: &[MapCandidate]) -> Self {
        let pages = mentions
            .iter()
            .map(|target| {
                let visible = page_visible(
                    viewer,
                    &target.universe_audience,
                    &target.node.audience,
                    target.node.deleted,
                );
                (target.node.id, visible)
            })
            .collect();
        let maps = map_refs
            .iter()
            .map(|map| (map.id, map_visible(viewer, &map.universe_audience, &map.audience)))
            .collect();
        Self { pages, maps }
    }
}

impl MentionVisibility for Targets {
    fn is_visible(&self, page_id: Uuid) -> bool {
        self.pages.get(&page_id).copied().unwrap_or(false)
    }

    fn map_visible(&self, map_id: Uuid) -> bool {
        self.maps.get(&map_id).copied().unwrap_or(false)
    }
}

/// What the page itself says to one viewer: its body, sheet, tags and relations. The page view
/// and the per-viewer derived state (projection hash and search document, SPEC §7) both start
/// from this, so they can never disagree about what a viewer sees (INV-2, INV-8).
pub(super) struct OwnContent {
    pub body: Doc,
    pub sheet: Option<Sheet>,
    pub tags: Vec<TagView>,
    /// Sorted for display ([`sort_relations`]).
    pub relations: Vec<RelationView>,
}

/// The page's own content for `viewer`, inside the page's effective audience `page_audience`
/// (which the caller has checked admits the viewer).
pub(super) fn own_content(
    viewer: &Viewer,
    page: &PageRecord,
    page_audience: &Audience,
    targets: &Targets,
    relations: &[RelationCandidate],
) -> OwnContent {
    let body = richtext::project(&page.body, viewer, page_audience, targets);
    let sheet = page
        .sheet
        .as_ref()
        .map(|sheet| sheet.project(viewer, page_audience, targets));
    let tags = page
        .tags
        .iter()
        .filter(|tag| viewer.is_dm() || tag.player_visible)
        .map(|tag| TagView {
            name: tag.name.clone(),
            player_visible: viewer.is_dm().then_some(tag.player_visible),
        })
        .collect();
    let mut relations: Vec<RelationView> = relations
        .iter()
        .filter_map(|candidate| project_relation(viewer, page.id, candidate))
        .collect();
    sort_relations(&mut relations);
    OwnContent {
        body,
        sheet,
        tags,
        relations,
    }
}

/// The relation kinds that make a character show up on a place (SPEC §6.2, §6.3).
pub const fn resident_kinds(kind: PageKind) -> &'static [RelationKind] {
    match kind {
        PageKind::Region => &[
            RelationKind::BornIn,
            RelationKind::ResidesIn,
            RelationKind::CurrentlyAt,
        ],
        PageKind::Site => &[
            RelationKind::ResidesIn,
            RelationKind::CurrentlyAt,
            RelationKind::WorksAt,
        ],
        _ => &[],
    }
}

/// Projects a page for `viewer`. `None` when the viewer may not see it, which the caller answers
/// exactly like a missing page (INV-4).
pub fn project_page(
    viewer: &Viewer,
    page: &PageRecord,
    ctx: &PageContext<'_>,
) -> Option<Projected<PageView>> {
    let universe = ctx.universe;
    if page.universe_id != universe.id
        || !ctx.tree.is_for(viewer, universe.id)
        || !page_visible(viewer, &universe.audience, &page.audience, page.deleted)
    {
        return None;
    }
    let page_audience = effective_audience(&universe.audience, &page.audience);

    let targets = Targets::new(viewer, ctx.mentions, ctx.map_refs);
    let is_visible = |id: Uuid| targets.is_visible(id);
    let OwnContent {
        body,
        sheet,
        tags,
        relations,
    } = own_content(viewer, page, &page_audience, &targets, ctx.relations);
    // Previews only for mentions that survived projection: a mention inside a hidden slot must
    // not reveal itself through the preview list.
    let mut shown = mentioned_pages(&body);
    if let Some(sheet) = &sheet {
        shown.extend(sheet.refs().into_iter().map(|reference| reference.target));
    }
    let mut mentions: Vec<MentionTargetView> = ctx
        .mentions
        .iter()
        .filter(|target| shown.contains(&target.node.id) && is_visible(target.node.id))
        .map(|target| MentionTargetView {
            id: target.node.id,
            title: target.node.title.clone(),
            slug: target.node.slug.clone(),
            kind: target.node.kind,
            summary: target.summary.clone(),
            image: target.image.clone(),
        })
        .collect();
    mentions.sort_by_key(|target| target.id);
    mentions.dedup_by_key(|target| target.id);

    let mut seen = BTreeSet::new();
    let mut backlinks: Vec<&PageNode> = ctx
        .backlinks
        .iter()
        .filter(|link| link.source.id != page.id)
        .filter(|link| {
            let source = &link.source;
            page_visible(viewer, &link.universe_audience, &source.audience, source.deleted)
                && Audience::narrow(
                    link.slot.as_ref(),
                    &effective_audience(&link.universe_audience, &source.audience),
                )
                .admits(viewer)
        })
        .map(|link| &link.source)
        .filter(|source| seen.insert(source.id))
        .collect();
    backlinks.sort_by(|a, b| {
        a.title
            .to_lowercase()
            .cmp(&b.title.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });

    let derived = DerivedView {
        sessions: sessions(viewer, page, ctx),
        residents: residents(viewer, page, ctx),
        maps: visible_map_links(viewer, ctx.depicting),
        pins: project_placements(viewer, ctx.placements),
        areas: project_area_placements(viewer, ctx.area_placements),
    };
    // Maps named in the visible sheet: for DMs every stored one that exists, for players those the
    // projection kept (a hidden map's field is empty for them).
    let named_maps = sheet.as_ref().map(Sheet::maps).unwrap_or_default();
    let maps: Vec<MapLinkView> = visible_map_links(viewer, ctx.map_refs)
        .into_iter()
        .filter(|map| named_maps.contains(&map.id))
        .collect();

    let accounts = sheet
        .as_ref()
        .map(|sheet| {
            sheet
                .accounts()
                .into_iter()
                .filter_map(|id| {
                    ctx.names.get(&id).map(|name| AccountLinkView {
                        id,
                        display_name: name.clone(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let dm = viewer
        .is_dm()
        .then(|| dm_view(page, universe, &page_audience, ctx));

    Some(Projected::new(PageView {
        id: page.id,
        universe: UniverseLinkView {
            id: universe.id,
            name: universe.name.clone(),
        },
        kind: page.kind,
        title: page.title.clone(),
        slug: page.slug.clone(),
        summary: page.summary.clone(),
        image: page.image.clone(),
        updated_at: ctx.changed_at,
        body: (!body.is_blank()).then_some(body),
        sheet,
        tags,
        ancestors: ctx
            .tree
            .ancestors(page.id)
            .into_iter()
            .map(PageLinkView::from_node)
            .collect(),
        children: ctx
            .tree
            .children(page.id)
            .into_iter()
            .map(PageLinkView::from_node)
            .collect(),
        backlinks: backlinks.into_iter().map(PageLinkView::from_node).collect(),
        mentions,
        relations,
        derived,
        accounts,
        maps,
        dm,
    }))
}

/// Session logs the viewer can see that mention the page (in a slot they can see) or feature it
/// through a relation they can see, by the session number as they may see it.
fn sessions(viewer: &Viewer, page: &PageRecord, ctx: &PageContext<'_>) -> Vec<SessionLinkView> {
    let featured: BTreeSet<Uuid> = ctx
        .relations
        .iter()
        .filter(|candidate| candidate.record.kind == RelationKind::FeaturesCharacter)
        .filter(|candidate| candidate.record.target == page.id && candidate.visible_to(viewer))
        .map(|candidate| candidate.record.source)
        .collect();
    let mut out: Vec<SessionLinkView> = Vec::new();
    for session in ctx.sessions {
        let node = &session.node;
        if node.id == page.id
            || node.kind != PageKind::SessionLog
            || !page_visible(viewer, &session.universe_audience, &node.audience, node.deleted)
            || out.iter().any(|link| link.page.id == node.id)
        {
            continue;
        }
        let session_audience = effective_audience(&session.universe_audience, &node.audience);
        let mentions = session
            .mention
            .as_ref()
            .is_some_and(|slot| Audience::narrow(slot.as_ref(), &session_audience).admits(viewer));
        if !mentions && !featured.contains(&node.id) {
            continue;
        }
        let none_visible = |_: Uuid| false;
        let number = session.sheet.as_ref().and_then(|sheet| {
            sheet
                .project(viewer, &session_audience, &none_visible)
                .session_number()
        });
        out.push(SessionLinkView {
            page: PageLinkView::from_node(node),
            number,
        });
    }
    // Numbered sessions first by number; the rest by title (a hidden number sorts like none).
    out.sort_by(|a, b| {
        (
            a.number.is_none(),
            a.number,
            a.page.title.to_lowercase(),
            a.page.id,
        )
            .cmp(&(
                b.number.is_none(),
                b.number,
                b.page.title.to_lowercase(),
                b.page.id,
            ))
    });
    out
}

/// Characters with a visible place relation to the page or to a page below it in the viewer's
/// tree, one entry per character and place.
fn residents(viewer: &Viewer, page: &PageRecord, ctx: &PageContext<'_>) -> Vec<ResidentView> {
    let kinds = resident_kinds(page.kind);
    if kinds.is_empty() {
        return Vec::new();
    }
    let mut places: BTreeSet<Uuid> = ctx.tree.descendants(page.id).into_iter().collect();
    places.insert(page.id);
    let mut grouped: BTreeMap<(Uuid, Uuid), (PageLinkView, PageLinkView, BTreeSet<RelationKind>)> =
        BTreeMap::new();
    for candidate in ctx.residents {
        let record = &candidate.record;
        if !kinds.contains(&record.kind)
            || !places.contains(&record.target)
            || candidate.source.node.kind != PageKind::Character
            || !candidate.visible_to(viewer)
        {
            continue;
        }
        grouped
            .entry((record.source, record.target))
            .or_insert_with(|| {
                (
                    PageLinkView::from_node(&candidate.source.node),
                    PageLinkView::from_node(&candidate.target.node),
                    BTreeSet::new(),
                )
            })
            .2
            .insert(record.kind);
    }
    let mut out: Vec<ResidentView> = grouped
        .into_values()
        .map(|(character, place, kinds)| ResidentView {
            character,
            place,
            kinds: kinds.into_iter().collect(),
        })
        .collect();
    out.sort_by(|a, b| {
        (a.character.title.to_lowercase(), a.character.id, a.place.id).cmp(&(
            b.character.title.to_lowercase(),
            b.character.id,
            b.place.id,
        ))
    });
    out
}

fn dm_view(
    page: &PageRecord,
    universe: &UniverseRecord,
    page_audience: &Audience,
    ctx: &PageContext<'_>,
) -> PageDmView {
    let targets: HashMap<Uuid, &MentionCandidate> = ctx
        .mentions
        .iter()
        .map(|target| (target.node.id, target))
        .collect();
    let mut refs = extract_refs(&page.body);
    if let Some(sheet) = &page.sheet {
        refs.extend(sheet.refs());
    }
    let mentions = merge_refs(refs)
        .into_iter()
        .map(|mention| {
            let status = match targets.get(&mention.target) {
                None => MentionStatus::Missing,
                Some(target) if target.node.deleted => MentionStatus::Deleted,
                Some(target) => {
                    let slot = Audience::narrow(mention.slot.as_ref(), page_audience);
                    let reach = effective_audience(&target.universe_audience, &target.node.audience);
                    if slot.is_within(&reach) {
                        MentionStatus::Ok
                    } else {
                        MentionStatus::Narrower
                    }
                }
            };
            MentionStatusView {
                page_id: mention.target,
                status,
            }
        })
        .collect();

    let mut secret_blocks: Vec<SecretBlockView> = page
        .body
        .secret_blocks()
        .map(|secret| SecretBlockView {
            id: secret.id,
            slot: None,
            effective_audience: Audience::narrow(Some(&secret.audience), page_audience),
        })
        .collect();

    let mut still_hidden = Vec::new();
    if *page_audience != Audience::AllPlayers {
        still_hidden.push(StillHiddenView {
            kind: HiddenKind::Page,
            id: page.id,
            slot: None,
            label: None,
            excerpt: None,
            audience: page.audience.clone(),
            effective_audience: page_audience.clone(),
        });
    }
    for secret in page.body.secret_blocks() {
        let effective = Audience::narrow(Some(&secret.audience), page_audience);
        if effective != Audience::AllPlayers {
            // Readable text only (an image gives its alt text and caption, never its id), like
            // the sheet's hidden slots.
            let text = extract_text_units(&Doc {
                blocks: secret.content.clone(),
            });
            still_hidden.push(StillHiddenView {
                kind: HiddenKind::SecretBlock,
                id: secret.id,
                slot: None,
                label: secret.label.clone(),
                excerpt: excerpt(&text),
                audience: secret.audience.clone(),
                effective_audience: effective,
            });
        }
    }
    if let Some(sheet) = &page.sheet {
        secret_blocks.extend(
            sheet
                .secret_blocks(page_audience)
                .into_iter()
                .map(|block| SecretBlockView {
                    id: block.id,
                    slot: Some(block.slot),
                    effective_audience: block.effective,
                }),
        );
        for hidden in sheet.hidden_slots(page_audience) {
            let kind = match (hidden.block, hidden.slot.field) {
                (Some(_), _) => HiddenKind::SecretBlock,
                (None, Some(_)) => HiddenKind::Field,
                (None, None) => HiddenKind::Section,
            };
            still_hidden.push(StillHiddenView {
                kind,
                id: hidden.block.unwrap_or(page.id),
                slot: Some(hidden.slot),
                label: hidden.label,
                excerpt: excerpt(&hidden.text),
                audience: hidden.audience,
                effective_audience: hidden.effective,
            });
        }
    }
    for candidate in ctx.relations {
        let Some(effective) = candidate.effective() else {
            continue;
        };
        let other = if candidate.record.source == page.id {
            &candidate.target
        } else {
            &candidate.source
        };
        if effective != Audience::AllPlayers {
            still_hidden.push(StillHiddenView {
                kind: HiddenKind::Relation,
                id: candidate.record.id,
                slot: None,
                label: None,
                excerpt: Some(other.node.title.clone()),
                audience: candidate.record.audience.clone(),
                effective_audience: effective.clone(),
            });
        }
        let notes = &candidate.record.content.notes;
        for (meta, slot) in RelationNotes::FIELDS.iter().zip(SectionFields::slots(notes)) {
            if !slot.has_value() {
                continue;
            }
            let own = meta.resolve(slot.own_audience());
            let note_effective = Audience::narrow(own.as_ref(), &effective);
            if note_effective != Audience::AllPlayers && note_effective != effective {
                still_hidden.push(StillHiddenView {
                    kind: HiddenKind::RelationNote,
                    id: candidate.record.id,
                    slot: Some(SlotRef {
                        group: "notes",
                        field: Some(meta.key),
                    }),
                    label: None,
                    excerpt: excerpt(&slot.text_units()),
                    audience: own.unwrap_or(Audience::AllPlayers),
                    effective_audience: note_effective,
                });
            }
        }
    }

    PageDmView {
        version: page.version,
        audience: page.audience.clone(),
        effective_audience: page_audience.clone(),
        universe_audience: universe.audience.clone(),
        parent_id: page.parent_id,
        created_at: page.created_at,
        updated_at: page.updated_at,
        created_by: page.created_by.and_then(|id| ctx.names.get(&id).cloned()),
        updated_by: page.updated_by.and_then(|id| ctx.names.get(&id).cloned()),
        secret_blocks,
        mentions,
        still_hidden,
        relation_conflicts: relation_conflicts(page.id, ctx.relations),
    }
}

/// Relations beyond their kind's cardinality at this page, counting only relations whose ends
/// are out of the trash.
fn relation_conflicts(page: Uuid, relations: &[RelationCandidate]) -> Vec<Uuid> {
    let mut by_slot: BTreeMap<(RelationKind, bool), Vec<Uuid>> = BTreeMap::new();
    for candidate in relations {
        if candidate.effective().is_none() {
            continue;
        }
        let record = &candidate.record;
        let meta = record.kind.meta();
        if record.source == page && meta.source_max.is_some() {
            by_slot.entry((record.kind, true)).or_default().push(record.id);
        }
        if record.target == page && meta.target_max.is_some() {
            by_slot.entry((record.kind, false)).or_default().push(record.id);
        }
    }
    let mut out = Vec::new();
    for ((kind, as_source), mut ids) in by_slot {
        let meta = kind.meta();
        let max = if as_source {
            meta.source_max
        } else {
            meta.target_max
        };
        if ids.len() > usize::from(max.unwrap_or(u8::MAX)) {
            ids.sort();
            out.extend(ids);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The first non-empty line, cut at a word boundary to about 80 characters.
pub(crate) fn excerpt(lines: &[String]) -> Option<String> {
    let line = lines
        .iter()
        .map(|line| line.trim_start_matches(['#', '-', '>', ' ']).trim())
        .find(|line| !line.is_empty())?;
    if line.chars().count() <= 80 {
        return Some(line.to_owned());
    }
    let cut: String = line.chars().take(80).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    Some(format!("{cut}…"))
}

/// A page in the navigation tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TreeNodeView {
    pub id: Uuid,
    pub title: String,
    pub slug: String,
    pub kind: PageKind,
    /// The nearest visible ancestor; absent at the root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<Uuid>,
}

/// The viewer's navigation tree of one universe. `None` for a tree built for someone else.
pub fn project_tree(
    viewer: &Viewer,
    universe: &UniverseRecord,
    tree: &PageTree,
) -> Option<Projected<Vec<TreeNodeView>>> {
    if !tree.is_for(viewer, universe.id) || !universe.audience.admits(viewer) {
        return None;
    }
    Some(Projected::new(
        tree.visible_nodes()
            .into_iter()
            .map(|(node, parent_id)| TreeNodeView {
                id: node.id,
                title: node.title.clone(),
                slug: node.slug.clone(),
                kind: node.kind,
                parent_id,
            })
            .collect(),
    ))
}

/// A page in the trash (DM only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TrashedPageView {
    pub id: Uuid,
    pub title: String,
    pub kind: PageKind,
    pub universe: UniverseLinkView,
    #[serde(with = "time::serde::rfc3339")]
    pub deleted_at: OffsetDateTime,
    /// When the page is deleted for good.
    #[serde(with = "time::serde::rfc3339")]
    pub purge_at: OffsetDateTime,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_by: Option<String>,
}

pub fn project_trash(
    viewer: &Viewer,
    items: Vec<TrashedPageView>,
) -> Result<Projected<Vec<TrashedPageView>>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(items))
}

/// A tag in DM tag management.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TagAdminView {
    pub id: Uuid,
    pub name: String,
    pub player_visible: bool,
    /// How many pages (trashed ones included) carry the tag.
    pub pages: i64,
}

pub fn project_tags(
    viewer: &Viewer,
    tags: Vec<TagAdminView>,
) -> Result<Projected<Vec<TagAdminView>>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(tags))
}

pub fn project_tag(viewer: &Viewer, tag: TagAdminView) -> Result<Projected<TagAdminView>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(tag))
}
