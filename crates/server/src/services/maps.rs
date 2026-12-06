//! Map use cases: loading a viewer's map view and the maps of a universe.

use std::collections::{BTreeSet, HashMap};

use loreforge_domain::audience::Audience;
use loreforge_domain::maps::{
    AreaRecord, AreaShape, ImageStatus, LayerKind, MapContext, MapImageRecord, MapRecord, MapSummaryView,
    MapView, PinColor, PinIcon, PinLink, PinRecord, check_position, map_audience, parse_area_shape,
    pin_audience, project_map, project_maps,
};
use loreforge_domain::pages::{LivePart, live_part_changes};
use loreforge_domain::richtext::{Doc, Profile, mentioned_pages, validate};
use loreforge_domain::viewer::Viewer;
use loreforge_domain::visibility::Projected;
use serde_json::Value;
use sqlx::SqliteConnection;
use uuid::Uuid;

use super::content::{
    check_players, load_page, load_universe, mention_candidates, rich_text_error, validate_audience,
};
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

/// The one place a part's audience is checked and assigned (REST updates and the tool layer both
/// come through here): normalizes it, checks every named account is a player, and stores it in
/// `current`. Says whether it differs from what was there.
pub async fn assign_audience(
    conn: &mut SqliteConnection,
    current: &mut Audience,
    audience: Audience,
) -> Result<bool, ApiError> {
    let audience = audience.normalized();
    validate_audience(&mut *conn, &audience).await?;
    let changed = *current != audience;
    *current = audience;
    Ok(changed)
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
    assign_audience(&mut *conn, &mut map.audience, audience).await?;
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
    assign_audience(&mut *conn, &mut layer.audience, audience).await?;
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
    assign_audience(&mut *conn, &mut group.audience, audience).await?;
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

// ---- pin and area writes (ADR-148) -----------------------------------------------------------
//
// Creating and editing pins and areas, shared by the REST handlers and the agent tools. A request
// from an actor that may not publish (`!can_widen`) can't change a part some player sees, and
// can't make one visible; the REST session always may.

/// A description as it arrives: JSON the service validates (REST), or a document already parsed
/// under the pin-description profile (agents, from Lore Markdown).
#[derive(Debug, Clone)]
pub enum DescriptionInput {
    Json(Value),
    Doc(Doc),
}

/// The ready base image of a map, whose pixels pins, areas and the default view are given in.
pub async fn base_image(conn: &mut SqliteConnection, map: Uuid) -> Result<Option<MapImageRecord>, ApiError> {
    let dm = ViewerKey {
        is_dm: true,
        player: String::new(),
    };
    Ok(repo::images(&mut *conn, &dm, map)
        .await?
        .into_iter()
        .map(repo::ImageRow::into_record)
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .find(|image| image.layer.is_none() && image.status == ImageStatus::Ready))
}

/// The map has no ready base image yet; `field` is the request field that needs one.
pub fn no_image(field: &'static str) -> ApiError {
    ApiError::invalid_field(
        "map_has_no_image",
        "Upload the map’s image and wait until it is ready before placing pins or drawing areas.",
        field,
    )
}

fn position(image: Option<&MapImageRecord>, x: f64, y: f64) -> Result<(), ApiError> {
    let image = image.ok_or_else(|| no_image("x"))?;
    Ok(check_position(x, y, image.width, image.height)?)
}

fn shape_on(image: Option<&MapImageRecord>, shape: AreaShape) -> Result<AreaShape, ApiError> {
    let image = image.ok_or_else(|| no_image("shape"))?;
    Ok(parse_area_shape(shape, image.width, image.height)?)
}

/// A pin or area description: validated under the pin-description profile, its secret blocks naming
/// only players, blank read as none.
async fn description(conn: &mut SqliteConnection, input: DescriptionInput) -> Result<Option<Doc>, ApiError> {
    let doc = match input {
        DescriptionInput::Json(value) => {
            validate(&value, Profile::PinDescription).map_err(|err| rich_text_error(&err, "description"))?
        }
        DescriptionInput::Doc(doc) => doc,
    };
    for secret in doc.secret_blocks() {
        check_players(&mut *conn, &secret.audience, "description").await?;
    }
    Ok((!doc.is_blank()).then_some(doc))
}

/// Checks a map part's references against its map: a floor of the map, a group of the map, and a
/// link to an existing page outside the trash or another existing map. `link` is passed only where
/// a request sets or changes it, so an unchanged link to a page in the trash stays (ADR-112). The
/// part's audience is checked only where a request sets it (ADR-074).
pub async fn check_refs(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    map: Uuid,
    floor: Option<Uuid>,
    group: Option<Uuid>,
    link: Option<PinLink>,
) -> Result<(), ApiError> {
    if let Some(floor) = floor {
        let layer = repo::find_layer(&mut *conn, floor).await?;
        if !layer.is_some_and(|layer| layer.map_id == map && layer.kind == LayerKind::Floor.key()) {
            return Err(ApiError::invalid_field(
                "invalid_floor",
                "Choose a floor of this map.",
                "floorId",
            ));
        }
    }
    if let Some(group) = group {
        let found = repo::find_group(&mut *conn, group).await?;
        if !found.is_some_and(|group| group.map_id == map) {
            return Err(ApiError::invalid_field(
                "invalid_group",
                "Choose a group of this map.",
                "groupId",
            ));
        }
    }
    let link_ok = match link {
        None => true,
        Some(PinLink::Page(page)) => load_page(&mut *conn, viewer, page).await?.is_some(),
        Some(PinLink::Map(other)) => other != map && repo::find(&mut *conn, other).await?.is_some(),
    };
    if !link_ok {
        return Err(ApiError::invalid_field(
            "invalid_link",
            "Link it to an existing page, or to another map.",
            "link",
        ));
    }
    Ok(())
}

/// The answer for a change to a pin or area some player sees, from an actor that may not publish.
fn live_part_scope(part: LivePart) -> ApiError {
    ApiError::invalid_field(
        "needs_publish_scope",
        match part {
            LivePart::Area => {
                "Players can already see this area, or this change would show it to them. A token without the publish scope can't change what players see on a map; it can edit areas that are DM-only."
            }
            _ => {
                "Players can already see this pin, or this change would show it to them. A token without the publish scope can't change what players see on a map; it can edit pins that are DM-only."
            }
        },
        "body",
    )
}

/// A part's effective audience (part ∩ group ∩ floor ∩ map ∩ universe), by the projector's own
/// function. A group or floor that is missing counts as DM-only.
async fn effective_of(
    conn: &mut SqliteConnection,
    map: &MapRecord,
    universe: &Audience,
    group: Option<Uuid>,
    floor: Option<Uuid>,
    own: &Audience,
) -> Result<Audience, ApiError> {
    let group_audience = match group {
        Some(id) => Some(match repo::find_group(&mut *conn, id).await? {
            Some(row) => row.into_record()?.audience,
            None => Audience::Dm,
        }),
        None => None,
    };
    let floor_audience = match floor {
        Some(id) => Some(match repo::find_layer(&mut *conn, id).await? {
            Some(row) => row.into_record()?.audience,
            None => Audience::Dm,
        }),
        None => None,
    };
    Ok(pin_audience(
        &map_audience(universe, &map.audience),
        group_audience.as_ref(),
        floor_audience.as_ref(),
        own,
    ))
}

async fn universe_audience(
    conn: &mut SqliteConnection,
    viewer: &Viewer,
    map: &MapRecord,
) -> Result<Audience, ApiError> {
    let (universe, _) = load_universe(&mut *conn, viewer, map.universe_id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    Ok(universe.audience)
}

/// What a request puts on a new pin.
#[derive(Debug, Clone)]
pub struct NewPin {
    pub x: f64,
    pub y: f64,
    /// Already parsed (`parse_pin_label`).
    pub label: String,
    pub show_label: Option<bool>,
    pub icon: Option<PinIcon>,
    pub color: Option<PinColor>,
    pub description: Option<DescriptionInput>,
    pub link: Option<PinLink>,
    pub floor: Option<Uuid>,
    pub group: Option<Uuid>,
    pub audience: Audience,
}

/// A pin change: what is `None` stays; the nested options clear with `Some(None)`.
#[derive(Debug, Clone, Default)]
pub struct PinPatch {
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub label: Option<String>,
    pub show_label: Option<bool>,
    pub icon: Option<Option<PinIcon>>,
    pub color: Option<Option<PinColor>>,
    pub description: Option<Option<DescriptionInput>>,
    pub link: Option<Option<PinLink>>,
    pub floor: Option<Option<Uuid>>,
    pub group: Option<Option<Uuid>>,
    pub audience: Option<Audience>,
}

/// Adds a pin to a map; its id.
pub async fn create_pin(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    map: Uuid,
    new: NewPin,
) -> Result<Uuid, ApiError> {
    let viewer = actor.viewer();
    stored_map(&mut *conn, map).await?;
    let image = base_image(&mut *conn, map).await?;
    position(image.as_ref(), new.x, new.y)?;
    let description = match new.description {
        Some(input) => description(&mut *conn, input).await?,
        None => None,
    };
    let pin = PinRecord {
        id: Uuid::now_v7(),
        map,
        x: new.x,
        y: new.y,
        label: new.label,
        show_label: new.show_label.unwrap_or(true),
        icon: new.icon,
        color: new.color,
        description,
        link: new.link,
        floor: new.floor,
        group: new.group,
        audience: new.audience,
    };
    check_refs(&mut *conn, &viewer, map, pin.floor, pin.group, pin.link).await?;
    validate_audience(&mut *conn, &pin.audience).await?;
    if !actor.can_widen && pin.audience != Audience::Dm {
        return Err(live_part_scope(LivePart::Pin));
    }
    repo::insert_pin(&mut *conn, &pin, now).await?;
    repo::touch_map(&mut *conn, map, actor.user_id, now).await?;
    Ok(pin.id)
}

/// Changes a pin; the map it is on.
pub async fn update_pin(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
    patch: PinPatch,
) -> Result<Uuid, ApiError> {
    let viewer = actor.viewer();
    let stored = repo::find_pin(&mut *conn, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()?;
    let mut pin = stored.clone();
    if patch.x.is_some() || patch.y.is_some() {
        pin.x = patch.x.unwrap_or(pin.x);
        pin.y = patch.y.unwrap_or(pin.y);
        let image = base_image(&mut *conn, pin.map).await?;
        position(image.as_ref(), pin.x, pin.y)?;
    }
    if let Some(label) = patch.label {
        pin.label = label;
    }
    if let Some(show_label) = patch.show_label {
        pin.show_label = show_label;
    }
    if let Some(icon) = patch.icon {
        pin.icon = icon;
    }
    if let Some(color) = patch.color {
        pin.color = color;
    }
    if let Some(value) = patch.description {
        pin.description = match value {
            Some(input) => description(&mut *conn, input).await?,
            None => None,
        };
    }
    // An unchanged link stays even if its target is in the trash now: a restore brings it back.
    let link_changed = patch.link.is_some_and(|link| link != pin.link);
    if let Some(link) = patch.link {
        pin.link = link;
    }
    if let Some(floor) = patch.floor {
        pin.floor = floor;
    }
    if let Some(group) = patch.group {
        pin.group = group;
    }
    if let Some(audience) = patch.audience {
        validate_audience(&mut *conn, &audience).await?;
        pin.audience = audience;
    }
    let link = if link_changed { pin.link } else { None };
    check_refs(&mut *conn, &viewer, pin.map, pin.floor, pin.group, link).await?;
    if !actor.can_widen && pin != stored {
        let map = stored_map(&mut *conn, pin.map).await?;
        let universe = universe_audience(&mut *conn, &viewer, &map).await?;
        let before = effective_of(
            &mut *conn,
            &map,
            &universe,
            stored.group,
            stored.floor,
            &stored.audience,
        )
        .await?;
        let after = effective_of(&mut *conn, &map, &universe, pin.group, pin.floor, &pin.audience).await?;
        if !live_part_changes(LivePart::Pin, &before, &after).is_ok() {
            return Err(live_part_scope(LivePart::Pin));
        }
        // Held back only by its container: the agent's text must not appear unreviewed when the DM
        // later reveals the container, so the edit takes the part's own audience back to `Dm`.
        pin.audience = Audience::Dm;
    }
    repo::update_pin(&mut *conn, &pin, now).await?;
    repo::touch_map(&mut *conn, pin.map, actor.user_id, now).await?;
    Ok(pin.map)
}

/// What a request puts on a new area.
#[derive(Debug, Clone)]
pub struct NewArea {
    pub shape: AreaShape,
    pub label: String,
    pub show_label: Option<bool>,
    pub color: Option<PinColor>,
    pub description: Option<DescriptionInput>,
    pub link: Option<PinLink>,
    pub floor: Option<Uuid>,
    pub group: Option<Uuid>,
    pub audience: Audience,
}

/// An area change, as for pins.
#[derive(Debug, Clone, Default)]
pub struct AreaPatch {
    pub shape: Option<AreaShape>,
    pub label: Option<String>,
    pub show_label: Option<bool>,
    pub color: Option<Option<PinColor>>,
    pub description: Option<Option<DescriptionInput>>,
    pub link: Option<Option<PinLink>>,
    pub floor: Option<Option<Uuid>>,
    pub group: Option<Option<Uuid>>,
    pub audience: Option<Audience>,
}

/// Adds an area to a map; its id.
pub async fn create_area(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    map: Uuid,
    new: NewArea,
) -> Result<Uuid, ApiError> {
    let viewer = actor.viewer();
    stored_map(&mut *conn, map).await?;
    let image = base_image(&mut *conn, map).await?;
    let shape = shape_on(image.as_ref(), new.shape)?;
    let description = match new.description {
        Some(input) => description(&mut *conn, input).await?,
        None => None,
    };
    let area = AreaRecord {
        id: Uuid::now_v7(),
        map,
        shape,
        label: new.label,
        show_label: new.show_label.unwrap_or(true),
        color: new.color,
        description,
        link: new.link,
        floor: new.floor,
        group: new.group,
        audience: new.audience,
    };
    check_refs(&mut *conn, &viewer, map, area.floor, area.group, area.link).await?;
    validate_audience(&mut *conn, &area.audience).await?;
    if !actor.can_widen && area.audience != Audience::Dm {
        return Err(live_part_scope(LivePart::Area));
    }
    repo::insert_area(&mut *conn, &area, now).await?;
    repo::touch_map(&mut *conn, map, actor.user_id, now).await?;
    Ok(area.id)
}

/// Changes an area; the map it is on.
pub async fn update_area(
    conn: &mut SqliteConnection,
    actor: &WriteActor,
    now: i64,
    id: Uuid,
    patch: AreaPatch,
) -> Result<Uuid, ApiError> {
    let viewer = actor.viewer();
    let stored = repo::find_area(&mut *conn, id)
        .await?
        .ok_or_else(ApiError::not_found)?
        .into_record()?;
    let mut area = stored.clone();
    if let Some(shape) = patch.shape {
        let image = base_image(&mut *conn, area.map).await?;
        area.shape = shape_on(image.as_ref(), shape)?;
    }
    if let Some(label) = patch.label {
        area.label = label;
    }
    if let Some(show_label) = patch.show_label {
        area.show_label = show_label;
    }
    if let Some(color) = patch.color {
        area.color = color;
    }
    if let Some(value) = patch.description {
        area.description = match value {
            Some(input) => description(&mut *conn, input).await?,
            None => None,
        };
    }
    let link_changed = patch.link.is_some_and(|link| link != area.link);
    if let Some(link) = patch.link {
        area.link = link;
    }
    if let Some(floor) = patch.floor {
        area.floor = floor;
    }
    if let Some(group) = patch.group {
        area.group = group;
    }
    if let Some(audience) = patch.audience {
        validate_audience(&mut *conn, &audience).await?;
        area.audience = audience;
    }
    let link = if link_changed { area.link } else { None };
    check_refs(&mut *conn, &viewer, area.map, area.floor, area.group, link).await?;
    if !actor.can_widen && area != stored {
        let map = stored_map(&mut *conn, area.map).await?;
        let universe = universe_audience(&mut *conn, &viewer, &map).await?;
        let before = effective_of(
            &mut *conn,
            &map,
            &universe,
            stored.group,
            stored.floor,
            &stored.audience,
        )
        .await?;
        let after = effective_of(
            &mut *conn,
            &map,
            &universe,
            area.group,
            area.floor,
            &area.audience,
        )
        .await?;
        if !live_part_changes(LivePart::Area, &before, &after).is_ok() {
            return Err(live_part_scope(LivePart::Area));
        }
        // Held back only by its container: the agent's text must not appear unreviewed when the DM
        // later reveals the container, so the edit takes the part's own audience back to `Dm`.
        area.audience = Audience::Dm;
    }
    repo::update_area(&mut *conn, &area, now).await?;
    repo::touch_map(&mut *conn, area.map, actor.user_id, now).await?;
    Ok(area.map)
}
