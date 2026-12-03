//! Map use cases: loading a viewer's map view and the maps of a universe.

use std::collections::{BTreeSet, HashMap};

use loreforge_domain::audience::Audience;
use loreforge_domain::maps::{
    MapContext, MapRecord, MapSummaryView, MapView, PinLink, project_map, project_maps,
};
use loreforge_domain::richtext::mentioned_pages;
use loreforge_domain::viewer::Viewer;
use loreforge_domain::visibility::Projected;
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::content::{check_players, load_universe, mention_candidates, validate_audience};
use super::derive;
use crate::http::ApiError;
use crate::maps::MapJobs;
use crate::repo::audience::ViewerKey;
use crate::repo::maps as repo;
use crate::services::actor::WriteActor;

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

// ---- audience writes (ADR-148) ---------------------------------------------------------------
//
// The audience-only parts of the map writes, shared by the agent tools. All of them are DM
// writes: the caller opened the transaction with `begin_dm_write` or `begin_agent_write`, a hidden
// object is a missing one, and a request that changes nothing writes nothing.

/// What an audience write on a map found: the map it belongs to and whether anything changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudienceWrite {
    pub map: Uuid,
    pub changed: bool,
}

async fn stored_map(conn: &mut SqliteConnection, id: Uuid) -> Result<MapRecord, ApiError> {
    repo::find(&mut *conn, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()
}

/// Sets a map's own audience.
pub async fn set_map_audience(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
    audience: Audience,
) -> Result<AudienceWrite, ApiError> {
    let mut map = stored_map(&mut *conn, id).await?;
    let audience = audience.normalized();
    if map.audience == audience {
        return Ok(AudienceWrite {
            map: id,
            changed: false,
        });
    }
    validate_audience(&mut *conn, &audience).await?;
    map.audience = audience;
    repo::update_map(
        &mut *conn,
        &repo::MapWrite {
            record: &map,
            by: actor.user_id,
            now,
        },
    )
    .await?;
    // Who sees the map fields naming it changed with it (ADR-122).
    derive::map_changed(&mut *conn, id, now).await?;
    Ok(AudienceWrite {
        map: id,
        changed: true,
    })
}

/// Sets the audience of a top-level secret block in a map's description.
pub async fn set_description_secret_audience(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
    block: Uuid,
    audience: Audience,
) -> Result<AudienceWrite, ApiError> {
    let mut map = stored_map(&mut *conn, id).await?;
    let audience = audience.normalized();
    let doc = map.description.as_ref().ok_or_else(ApiError::not_found)?;
    let changed_doc = doc
        .set_secret_audience(block, audience)
        .ok_or_else(ApiError::not_found)?;
    if &changed_doc == doc {
        return Ok(AudienceWrite {
            map: id,
            changed: false,
        });
    }
    for secret in changed_doc.secret_blocks() {
        check_players(&mut *conn, &secret.audience, "audience").await?;
    }
    map.description = Some(changed_doc);
    repo::update_map(
        &mut *conn,
        &repo::MapWrite {
            record: &map,
            by: actor.user_id,
            now,
        },
    )
    .await?;
    Ok(AudienceWrite {
        map: id,
        changed: true,
    })
}

/// Sets the audience of a floor or overlay.
pub async fn set_layer_audience(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
    audience: Audience,
) -> Result<AudienceWrite, ApiError> {
    let mut layer = repo::find_layer(&mut *conn, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()?;
    let audience = audience.normalized();
    if layer.audience == audience {
        return Ok(AudienceWrite {
            map: layer.map,
            changed: false,
        });
    }
    validate_audience(&mut *conn, &audience).await?;
    layer.audience = audience;
    repo::update_layer(&mut *conn, &layer).await?;
    repo::touch_map(&mut *conn, layer.map, actor.user_id, now).await?;
    Ok(AudienceWrite {
        map: layer.map,
        changed: true,
    })
}

/// Sets the audience of a pin group.
pub async fn set_group_audience(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
    audience: Audience,
) -> Result<AudienceWrite, ApiError> {
    let mut group = repo::find_group(&mut *conn, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()?;
    let audience = audience.normalized();
    if group.audience == audience {
        return Ok(AudienceWrite {
            map: group.map,
            changed: false,
        });
    }
    validate_audience(&mut *conn, &audience).await?;
    group.audience = audience;
    repo::update_group(&mut *conn, &group).await?;
    repo::touch_map(&mut *conn, group.map, actor.user_id, now).await?;
    Ok(AudienceWrite {
        map: group.map,
        changed: true,
    })
}

/// Sets the audience of several pins of one map, all or none: an id that is not on the map is a
/// missing one.
pub async fn set_pins_audience(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    map: Uuid,
    ids: &[Uuid],
    audience: Audience,
) -> Result<AudienceWrite, ApiError> {
    stored_map(&mut *conn, map).await?;
    let audience = audience.normalized();
    let wanted: BTreeSet<Uuid> = ids.iter().copied().collect();
    let mut found = 0;
    let mut changed = false;
    let mut checked = false;
    for row in repo::all_pins(&mut *conn, map).await? {
        if !wanted.contains(&row.id) {
            continue;
        }
        found += 1;
        let mut pin = row.into_record()?;
        if pin.audience == audience {
            continue;
        }
        if !checked {
            validate_audience(&mut *conn, &audience).await?;
            checked = true;
        }
        pin.audience = audience.clone();
        repo::update_pin(&mut *conn, &pin, now).await?;
        changed = true;
    }
    if found != wanted.len() {
        return Err(ApiError::not_found());
    }
    if changed {
        repo::touch_map(&mut *conn, map, actor.user_id, now).await?;
    }
    Ok(AudienceWrite { map, changed })
}

/// Sets the audience of several areas of one map, all or none.
pub async fn set_areas_audience(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    map: Uuid,
    ids: &[Uuid],
    audience: Audience,
) -> Result<AudienceWrite, ApiError> {
    stored_map(&mut *conn, map).await?;
    let audience = audience.normalized();
    let wanted: BTreeSet<Uuid> = ids.iter().copied().collect();
    let mut found = 0;
    let mut changed = false;
    let mut checked = false;
    for row in repo::all_areas(&mut *conn, map).await? {
        if !wanted.contains(&row.id) {
            continue;
        }
        found += 1;
        let mut area = row.into_record()?;
        if area.audience == audience {
            continue;
        }
        if !checked {
            validate_audience(&mut *conn, &audience).await?;
            checked = true;
        }
        area.audience = audience.clone();
        repo::update_area(&mut *conn, &area, now).await?;
        changed = true;
    }
    if found != wanted.len() {
        return Err(ApiError::not_found());
    }
    if changed {
        repo::touch_map(&mut *conn, map, actor.user_id, now).await?;
    }
    Ok(AudienceWrite { map, changed })
}

/// The map a pin or an area is on, to address bulk writes by part id.
pub async fn map_of_part(
    conn: &mut SqliteConnection,
    pin: Option<Uuid>,
    area: Option<Uuid>,
) -> Result<Uuid, ApiError> {
    if let Some(id) = pin {
        return Ok(repo::find_pin(&mut *conn, id)
            .await?
            .ok_or_else(ApiError::not_found)?
            .into_record()?
            .map);
    }
    let id = area.ok_or_else(ApiError::not_found)?;
    Ok(repo::find_area(&mut *conn, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()?
        .map)
}
