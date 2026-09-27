//! Universes (SPEC §3): top-level containers with their own audience. Every page belongs to
//! exactly one; a page's effective audience is always narrowed by its universe's (INV-3).

use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::audience::Audience;
use crate::pages::{PageKind, PageLinkView, page_visible};
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// A universe as loaded by the server.
#[derive(Debug, Clone)]
pub struct UniverseRecord {
    pub id: Uuid,
    pub name: String,
    pub summary: Option<String>,
    pub audience: Audience,
    pub home_page_id: Option<Uuid>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

/// A universe's home page, as a candidate for the view (it may be hidden or trashed).
#[derive(Debug, Clone)]
pub struct HomePageCandidate {
    pub id: Uuid,
    pub title: String,
    pub slug: String,
    pub kind: PageKind,
    pub audience: Audience,
    pub deleted: bool,
}

/// What only DMs see about a universe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UniverseDmView {
    pub audience: Audience,
    /// The stored home page, even when players can't see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_page_id: Option<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// A universe as one viewer may see it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct UniverseView {
    pub id: Uuid,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The home page, if the viewer can see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_page: Option<PageLinkView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dm: Option<UniverseDmView>,
}

fn view(
    viewer: &Viewer,
    universe: &UniverseRecord,
    home: Option<&HomePageCandidate>,
) -> Option<UniverseView> {
    if !universe.audience.admits(viewer) {
        return None;
    }
    let home_page = home
        .filter(|home| Some(home.id) == universe.home_page_id)
        .filter(|home| page_visible(viewer, &universe.audience, &home.audience, home.deleted))
        .map(|home| PageLinkView {
            id: home.id,
            title: home.title.clone(),
            slug: home.slug.clone(),
            kind: home.kind,
        });
    Some(UniverseView {
        id: universe.id,
        name: universe.name.clone(),
        summary: universe.summary.clone(),
        home_page,
        dm: viewer.is_dm().then(|| UniverseDmView {
            audience: universe.audience.clone(),
            home_page_id: universe.home_page_id,
            created_at: universe.created_at,
            updated_at: universe.updated_at,
        }),
    })
}

/// One universe. `None` when the viewer may not see it (answered like a missing one, INV-4).
pub fn project_universe(
    viewer: &Viewer,
    universe: &UniverseRecord,
    home: Option<&HomePageCandidate>,
) -> Option<Projected<UniverseView>> {
    view(viewer, universe, home).map(Projected::new)
}

/// The universes the viewer can see, by name.
pub fn project_universes(
    viewer: &Viewer,
    universes: &[(UniverseRecord, Option<HomePageCandidate>)],
) -> Projected<Vec<UniverseView>> {
    let mut views: Vec<UniverseView> = universes
        .iter()
        .filter_map(|(universe, home)| view(viewer, universe, home.as_ref()))
        .collect();
    views.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    Projected::new(views)
}
