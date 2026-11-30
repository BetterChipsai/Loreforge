//! Map use cases: loading a viewer's map view and the maps of a universe.

use std::collections::{BTreeSet, HashMap};

use loreforge_domain::maps::{
    MapContext, MapRecord, MapSummaryView, MapView, PinLink, project_map, project_maps,
};
use loreforge_domain::richtext::mentioned_pages;
use loreforge_domain::viewer::Viewer;
use loreforge_domain::visibility::Projected;
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::content::{load_universe, mention_candidates};
use crate::http::ApiError;
use crate::maps::MapJobs;
use crate::repo::audience::ViewerKey;
use crate::repo::maps as repo;

/// A map, if the viewer may see it.
pub async fn load_map(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    id: Uuid,
) -> Result<Option<MapRecord>, ApiError> {
    repo::find_visible(&mut *conn, &ViewerKey::of(viewer), id)
        .await?
        .map(repo::MapRow::into_record)
        .transpose()
}

/// The map as `viewer` may see it: 404 for hidden and missing maps alike (INV-4).
pub async fn map_view(
    conn: &mut SqliteConnection,
    jobs: &MapJobs,
    viewer: &Viewer,
    id: Uuid,
) -> Result<Projected<MapView>, ApiError> {
    let map = load_map(conn, viewer, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let (universe, _) = load_universe(conn, viewer, map.universe_id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let key = ViewerKey::of(viewer);
    let layers = repo::layers(&mut *conn, &key, id)
        .await?
        .into_iter()
        .map(repo::LayerRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;
    let groups = repo::groups(&mut *conn, &key, id)
        .await?
        .into_iter()
        .map(repo::GroupRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;
    let pins = repo::pins(&mut *conn, &key, id)
        .await?
        .into_iter()
        .map(repo::PinRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;
    let areas = repo::areas(&mut *conn, &key, id)
        .await?
        .into_iter()
        .map(repo::AreaRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;
    let images = repo::images(&mut *conn, &key, id)
        .await?
        .into_iter()
        .map(repo::ImageRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;

    // Pages the map names: what it depicts, pin and area links, and mentions in every description
    // (hidden ones too: the projector decides).
    let mut page_ids: BTreeSet<Uuid> = map.depicts.into_iter().collect();
    if let Some(description) = &map.description {
        page_ids.extend(mentioned_pages(description));
    }
    let mut map_ids: BTreeSet<Uuid> = BTreeSet::new();
    let parts = pins
        .iter()
        .map(|pin| (pin.link, pin.description.as_ref()))
        .chain(areas.iter().map(|area| (area.link, area.description.as_ref())));
    for (link, description) in parts {
        match link {
            Some(PinLink::Page(page)) => {
                page_ids.insert(page);
            }
            Some(PinLink::Map(other)) => {
                map_ids.insert(other);
            }
            None => {}
        }
        if let Some(description) = description {
            page_ids.extend(mentioned_pages(description));
        }
    }
    let page_ids: Vec<Uuid> = page_ids.into_iter().collect();
    let pages = mention_candidates(&mut *conn, &key, &page_ids).await?;
    let map_ids: Vec<Uuid> = map_ids.into_iter().collect();
    let maps = repo::candidates(&mut *conn, &key, &map_ids)
        .await?
        .into_iter()
        .map(repo::CandidateRow::into_candidate)
        .collect::<Result<Vec<_>, _>>()?;
    let progress = if viewer.is_dm() {
        jobs.progress()
    } else {
        HashMap::new()
    };
    let ctx = MapContext {
        universe: &universe,
        images: &images,
        layers: &layers,
        groups: &groups,
        pins: &pins,
        areas: &areas,
        pages: &pages,
        maps: &maps,
        progress: &progress,
    };
    project_map(viewer, &map, &ctx).ok_or_else(|| {
        // The SQL filter admitted the map but the projector refused it: fail closed.
        tracing::error!(map = %id, "visibility check disagrees with the SQL filter");
        ApiError::not_found()
    })
}

/// The maps of a universe the viewer can see: 404 for a hidden or missing universe (INV-4).
pub async fn map_list(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    universe: Uuid,
) -> Result<Projected<Vec<MapSummaryView>>, ApiError> {
    let (universe, _) = load_universe(conn, viewer, universe)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let key = ViewerKey::of(viewer);
    let maps = repo::list_visible(&mut *conn, &key, universe.id)
        .await?
        .into_iter()
        .map(repo::MapRow::into_record)
        .collect::<Result<Vec<_>, _>>()?;
    let ids: Vec<Uuid> = maps.iter().map(|map| map.id).collect();
    let mut images: HashMap<Uuid, _> = repo::base_images(&mut *conn, &ids)
        .await?
        .into_iter()
        .map(|row| row.into_record().map(|image| (image.map, image)))
        .collect::<Result<_, _>>()?;
    let depicted: Vec<Uuid> = maps
        .iter()
        .filter_map(|map| map.depicts)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let pages = mention_candidates(&mut *conn, &key, &depicted).await?;
    let maps: Vec<_> = maps
        .into_iter()
        .map(|map| {
            let image = images.remove(&map.id);
            (map, image)
        })
        .collect();
    project_maps(viewer, &universe, &maps, &pages).ok_or_else(ApiError::not_found)
}
