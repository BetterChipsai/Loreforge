//! The home screen (SPEC §7). A player (and a DM viewing as one) gets their feed: "New for you"
//! (pages whose visible content changed since their feed starts, ADR-119), "Previously on…" (the
//! latest session recap they may see), their own character, and the universes with their home
//! pages. A DM gets the dashboard: DM-only drafts and recent edits.
//!
//! Every list is worked out from the viewer's own projection: the server hands in candidates, and
//! every one is checked again here (INV-4, INV-8).

mod markdown;

use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audience::Audience;
use crate::kinds::Sheet;
use crate::pages::{PageKind, PageLinkView, PageNode, UniverseLinkView, effective_audience, page_visible};
use crate::richtext::extract_text_units;
use crate::universes::{HomePageCandidate, UniverseRecord, UniverseView, project_universes};
use crate::viewer::Viewer;
use crate::visibility::Projected;

pub use markdown::home_markdown;

/// At most this many pages in "New for you" and in each dashboard list.
pub const FEED_LIMIT: usize = 50;
pub const DASHBOARD_LIMIT: usize = 20;

/// A page whose visible content changed for the viewer since their feed starts.
#[derive(Debug, Clone)]
pub struct FeedCandidate {
    pub node: PageNode,
    pub universe_id: Uuid,
    pub universe_name: String,
    pub universe_audience: Audience,
    pub summary: Option<String>,
    /// The viewer's `visible_changed_at` for the page.
    pub changed_at: OffsetDateTime,
}

/// A session log the viewer may see, for "Previously on…".
#[derive(Debug, Clone)]
pub struct RecapCandidate {
    pub node: PageNode,
    pub universe_audience: Audience,
    pub sheet: Option<Sheet>,
    /// The viewer's `visible_changed_at` for the page, if derived.
    pub changed_at: Option<OffsetDateTime>,
}

/// A character page that may name the viewer as its player.
#[derive(Debug, Clone)]
pub struct CharacterCandidate {
    pub node: PageNode,
    pub universe_audience: Audience,
    pub sheet: Option<Sheet>,
}

/// A page for the DM's dashboard.
#[derive(Debug, Clone)]
pub struct DashboardCandidate {
    pub node: PageNode,
    pub universe_id: Uuid,
    pub universe_name: String,
    pub universe_audience: Audience,
    pub updated_at: OffsetDateTime,
}

/// Everything the home screen is built from. Each list may hold more than the viewer may see.
pub struct HomeInput<'a> {
    pub universes: &'a [(UniverseRecord, Option<HomePageCandidate>)],
    /// Newest first.
    pub feed: &'a [FeedCandidate],
    pub sessions: &'a [RecapCandidate],
    pub characters: &'a [CharacterCandidate],
    /// DMs only: every page outside the trash.
    pub pages: &'a [DashboardCandidate],
}

/// A page in "New for you".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct FeedItemView {
    pub page: PageLinkView,
    pub universe: UniverseLinkView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// When what the viewer can see of the page last changed.
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// The latest session recap the viewer may see ("Previously on…").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RecapView {
    pub page: PageLinkView,
    /// The session number, when the viewer may see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<i64>,
    /// The start of the recap as plain text (the page holds all of it).
    pub excerpt: String,
}

/// A player's home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct FeedView {
    /// Pages whose visible content changed since the feed starts, newest first.
    pub new_for_you: Vec<FeedItemView>,
    /// More pages changed than are listed.
    pub more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previously_on: Option<RecapView>,
    /// Visible player-character pages whose player account is the viewer, by title.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub your_characters: Vec<PageLinkView>,
}

/// A page on the DM's dashboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DashboardItemView {
    pub page: PageLinkView,
    pub universe: UniverseLinkView,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// The DM's home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct DashboardView {
    /// Pages no player can see yet (their effective audience is DM only), last changed first.
    pub drafts: Vec<DashboardItemView>,
    /// Pages by when they were last changed, newest first.
    pub recent_edits: Vec<DashboardItemView>,
}

/// The home screen for one viewer: `feed` for players (and DMs viewing as one), `dashboard` for
/// DMs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct HomeView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feed: Option<FeedView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dashboard: Option<DashboardView>,
    /// The universes the viewer can see, each with its home page if the viewer can see it.
    pub universes: Vec<UniverseView>,
}

fn link(node: &PageNode) -> PageLinkView {
    PageLinkView::from_node(node)
}

/// The recap as one line of plain text, cut at a word to about 280 characters.
fn recap_excerpt(sheet: &Sheet) -> Option<String> {
    let text = extract_text_units(sheet.session_recap()?).join(" ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= 280 {
        return Some(text);
    }
    let cut: String = text.chars().take(280).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    Some(format!("{cut}…"))
}

fn feed(viewer: &Viewer, input: &HomeInput<'_>) -> FeedView {
    let mut items: Vec<&FeedCandidate> = input
        .feed
        .iter()
        .filter(|item| {
            page_visible(
                viewer,
                &item.universe_audience,
                &item.node.audience,
                item.node.deleted,
            )
        })
        .collect();
    items.sort_by(|a, b| {
        b.changed_at
            .cmp(&a.changed_at)
            .then_with(|| a.node.id.cmp(&b.node.id))
    });
    let mut seen = std::collections::BTreeSet::new();
    items.retain(|item| seen.insert(item.node.id));
    let more = items.len() > FEED_LIMIT;
    let new_for_you = items
        .into_iter()
        .take(FEED_LIMIT)
        .map(|item| FeedItemView {
            page: link(&item.node),
            universe: UniverseLinkView {
                id: item.universe_id,
                name: item.universe_name.clone(),
            },
            summary: item.summary.clone(),
            updated_at: item.changed_at,
        })
        .collect();

    // The latest recap: by the session number the viewer may see (numbered first), then by when
    // the viewer last saw it change.
    let none_visible = |_: Uuid| false;
    let mut recaps: Vec<(Option<i64>, Option<OffsetDateTime>, &PageNode, String)> = input
        .sessions
        .iter()
        .filter(|session| session.node.kind == PageKind::SessionLog)
        .filter(|session| {
            page_visible(
                viewer,
                &session.universe_audience,
                &session.node.audience,
                session.node.deleted,
            )
        })
        .filter_map(|session| {
            let audience = effective_audience(&session.universe_audience, &session.node.audience);
            let projected = session.sheet.as_ref()?.project(viewer, &audience, &none_visible);
            let excerpt = recap_excerpt(&projected)?;
            Some((
                projected.session_number(),
                session.changed_at,
                &session.node,
                excerpt,
            ))
        })
        .collect();
    recaps.sort_by(|a, b| {
        (b.0.is_some(), b.0, b.1)
            .cmp(&(a.0.is_some(), a.0, a.1))
            .then_with(|| a.2.title.to_lowercase().cmp(&b.2.title.to_lowercase()))
            .then_with(|| a.2.id.cmp(&b.2.id))
    });
    let previously_on = recaps
        .into_iter()
        .next()
        .map(|(number, _, node, excerpt)| RecapView {
            page: link(node),
            number,
            excerpt,
        });

    let mut your_characters: Vec<PageLinkView> = input
        .characters
        .iter()
        .filter(|character| character.node.kind == PageKind::Character)
        .filter(|character| {
            page_visible(
                viewer,
                &character.universe_audience,
                &character.node.audience,
                character.node.deleted,
            )
        })
        .filter(|character| {
            let audience = effective_audience(&character.universe_audience, &character.node.audience);
            character.sheet.as_ref().is_some_and(|sheet| {
                sheet
                    .project(viewer, &audience, &none_visible)
                    .accounts()
                    .contains(&viewer.user_id)
            })
        })
        .map(|character| link(&character.node))
        .collect();
    your_characters.sort_by(|a, b| {
        a.title
            .to_lowercase()
            .cmp(&b.title.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    your_characters.dedup_by_key(|character| character.id);

    FeedView {
        new_for_you,
        more,
        previously_on,
        your_characters,
    }
}

fn dashboard(input: &HomeInput<'_>) -> DashboardView {
    let mut pages: Vec<&DashboardCandidate> = input.pages.iter().filter(|page| !page.node.deleted).collect();
    pages.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.node.id.cmp(&b.node.id))
    });
    let item = |page: &&DashboardCandidate| DashboardItemView {
        page: link(&page.node),
        universe: UniverseLinkView {
            id: page.universe_id,
            name: page.universe_name.clone(),
        },
        updated_at: page.updated_at,
    };
    let drafts = pages
        .iter()
        .filter(|page| effective_audience(&page.universe_audience, &page.node.audience) == Audience::Dm)
        .take(DASHBOARD_LIMIT)
        .map(item)
        .collect();
    let recent_edits = pages.iter().take(DASHBOARD_LIMIT).map(item).collect();
    DashboardView { drafts, recent_edits }
}

/// The home screen for `viewer`.
pub fn project_home(viewer: &Viewer, input: &HomeInput<'_>) -> Projected<HomeView> {
    let universes = project_universes(viewer, input.universes).into_inner();
    let (feed, dashboard) = if viewer.is_dm() {
        (None, Some(dashboard(input)))
    } else {
        (Some(feed(viewer, input)), None)
    };
    Projected::new(HomeView {
        feed,
        dashboard,
        universes,
    })
}

#[cfg(test)]
mod tests;
