//! Page views and their projectors (INV-2, INV-4, INV-5, INV-8).
//!
//! Hidden and empty slots are omitted alike (ADR-017). DM-only facts (version, audiences,
//! timestamps, authors, secret-block and mention diagnostics) travel in the separate `dm` block,
//! which is only ever filled for a DM viewer (ADR-015).

use std::collections::{BTreeSet, HashMap};

use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use super::tree::{PageNode, PageTree};
use super::{PageKind, PageRecord, effective_audience, page_visible};
use crate::accounts::NotPermitted;
use crate::audience::Audience;
use crate::richtext::{self, Doc, extract_refs, extract_text_lines, mentioned_pages};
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
    fn from_node(node: &PageNode) -> Self {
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
    pub effective_audience: Audience,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum HiddenKind {
    Page,
    SecretBlock,
}

/// An element of the page that not every player can see yet (the DM's "Still hidden" list).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct StillHiddenView {
    pub kind: HiddenKind,
    /// The page's or the secret block's id.
    pub id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The start of the hidden text, to recognize it by.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    /// The audience set on the element itself. When it is already all players, a container
    /// (the universe or the page) is what hides it.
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Doc>,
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
    /// The pages mentioned in the visible body that the viewer can see, for hover previews.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<MentionTargetView>,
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

/// A page mentioned in the projected page's body.
#[derive(Debug, Clone)]
pub struct MentionCandidate {
    pub node: PageNode,
    pub universe_audience: Audience,
    pub summary: Option<String>,
}

/// Everything around a page that its view needs. The tree must be built for the same viewer and
/// universe; the projector refuses it otherwise.
pub struct PageContext<'a> {
    pub universe: &'a UniverseRecord,
    pub tree: &'a PageTree,
    pub backlinks: &'a [BacklinkCandidate],
    /// Mentioned pages that exist (in or out of the trash).
    pub mentions: &'a [MentionCandidate],
    /// Display names of accounts, for the DM's author fields.
    pub names: &'a HashMap<Uuid, String>,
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

    let target_visible: HashMap<Uuid, bool> = ctx
        .mentions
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
    let is_visible = |id: Uuid| target_visible.get(&id).copied().unwrap_or(false);

    let body = richtext::project(&page.body, viewer, &page_audience, &is_visible);
    // Previews only for mentions that survived projection: a mention inside a hidden secret block
    // must not reveal itself through the preview list.
    let shown = mentioned_pages(&body);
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
        })
        .collect();
    mentions.sort_by_key(|target| target.id);
    mentions.dedup_by_key(|target| target.id);

    let tags = page
        .tags
        .iter()
        .filter(|tag| viewer.is_dm() || tag.player_visible)
        .map(|tag| TagView {
            name: tag.name.clone(),
            player_visible: viewer.is_dm().then_some(tag.player_visible),
        })
        .collect();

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
        body: (!body.is_blank()).then_some(body),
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
        dm,
    }))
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
    let mentions = extract_refs(&page.body)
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

    let secret_blocks: Vec<SecretBlockView> = page
        .body
        .secret_blocks()
        .map(|secret| SecretBlockView {
            id: secret.id,
            effective_audience: Audience::narrow(Some(&secret.audience), page_audience),
        })
        .collect();

    let mut still_hidden = Vec::new();
    if *page_audience != Audience::AllPlayers {
        still_hidden.push(StillHiddenView {
            kind: HiddenKind::Page,
            id: page.id,
            label: None,
            excerpt: None,
            audience: page.audience.clone(),
            effective_audience: page_audience.clone(),
        });
    }
    for secret in page.body.secret_blocks() {
        let effective = Audience::narrow(Some(&secret.audience), page_audience);
        if effective != Audience::AllPlayers {
            let lines = extract_text_lines(&Doc {
                blocks: secret.content.clone(),
            });
            still_hidden.push(StillHiddenView {
                kind: HiddenKind::SecretBlock,
                id: secret.id,
                label: secret.label.clone(),
                excerpt: excerpt(&lines),
                audience: secret.audience.clone(),
                effective_audience: effective,
            });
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
    }
}

/// The first non-empty line, cut at a word boundary to about 80 characters.
fn excerpt(lines: &[String]) -> Option<String> {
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
