//! Map storage (SPEC §8): maps, layers, pin groups, pins, areas (ADR-134) and map images.
//!
//! Reads for a viewer carry the whole visibility predicate in SQL (universe ∩ map, ∩ layer for
//! layers and their images, ∩ group ∩ floor for pins and areas), and the domain checks every row
//! again (ADR-016). DMs get every row.

use loreforge_domain::assets::ImageFormat;
use loreforge_domain::audience::Audience;
use loreforge_domain::maps::{
    AreaRecord, AreaShape, ImageStatus, LayerKind, LayerRecord, MapCandidate, MapImageRecord, MapRecord,
    MapScale, MapViewport, PinColor, PinGroupRecord, PinIcon, PinLink, PinRecord, PlacementCandidate,
};
use loreforge_domain::richtext::{Doc, Profile, validate};
use serde_json::Value;
use sqlx::{SqliteConnection, SqliteExecutor};
use uuid::Uuid;

use super::audience::{self, ViewerKey};
use super::pages::id_list;
use crate::clock::datetime;
use crate::http::ApiError;
use crate::maps::Built;

fn stored_doc(stored: Option<&str>, profile: Profile) -> Result<Option<Doc>, ApiError> {
    stored
        .map(|text| {
            let value: Value = serde_json::from_str(text).map_err(ApiError::internal)?;
            validate(&value, profile).map_err(ApiError::internal)
        })
        .transpose()
}

/// A rich-text document as stored (TipTap JSON).
pub fn store_doc(doc: Option<&Doc>) -> Option<String> {
    doc.map(|doc| serde_json::to_string(doc).expect("a document serializes"))
}

#[derive(Debug)]
pub struct MapRow {
    pub id: Uuid,
    pub universe_id: Uuid,
    pub title: String,
    pub description: Option<String>,
    pub base_label: Option<String>,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub depicts_page_id: Option<Uuid>,
    pub scale_distance: Option<f64>,
    pub scale_unit: Option<String>,
    pub view_x: Option<f64>,
    pub view_y: Option<f64>,
    pub view_zoom: Option<f64>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl MapRow {
    pub fn into_record(self) -> Result<MapRecord, ApiError> {
        Ok(MapRecord {
            id: self.id,
            universe_id: self.universe_id,
            title: self.title,
            description: stored_doc(self.description.as_deref(), Profile::MapDescription)?,
            base_label: self.base_label,
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
            depicts: self.depicts_page_id,
            scale: self
                .scale_distance
                .zip(self.scale_unit)
                .map(|(distance, unit)| MapScale { distance, unit }),
            default_view: match (self.view_x, self.view_y, self.view_zoom) {
                (Some(x), Some(y), Some(zoom)) => Some(MapViewport { x, y, zoom }),
                _ => None,
            },
            created_at: datetime(self.created_at),
            updated_at: datetime(self.updated_at),
        })
    }
}

/// A map, whoever may see it (DM writes).
pub async fn find(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<MapRow>, sqlx::Error> {
    sqlx::query_as!(
        MapRow,
        r#"SELECT id AS "id: Uuid", universe_id AS "universe_id: Uuid", title, description, base_label,
                  audience_kind, audience_players, depicts_page_id AS "depicts_page_id?: Uuid",
                  scale_distance, scale_unit, view_x, view_y, view_zoom, created_at, updated_at
           FROM maps WHERE id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

/// A map, if the viewer may see it (admitted by both universe and map).
pub async fn find_visible(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    id: Uuid,
) -> Result<Option<MapRow>, sqlx::Error> {
    sqlx::query_as!(
        MapRow,
        r#"SELECT m.id AS "id: Uuid", m.universe_id AS "universe_id: Uuid", m.title, m.description, m.base_label,
                  m.audience_kind, m.audience_players, m.depicts_page_id AS "depicts_page_id?: Uuid",
                  m.scale_distance, m.scale_unit, m.view_x, m.view_y, m.view_zoom, m.created_at, m.updated_at
           FROM maps m JOIN universes u ON u.id = m.universe_id
           WHERE m.id = ?3
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (m.audience_kind = 'all' OR (m.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(m.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        id
    )
    .fetch_optional(exec)
    .await
}

/// The maps of a universe the viewer may see (the caller checks the universe).
pub async fn list_visible(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    universe: Uuid,
) -> Result<Vec<MapRow>, sqlx::Error> {
    sqlx::query_as!(
        MapRow,
        r#"SELECT m.id AS "id: Uuid", m.universe_id AS "universe_id: Uuid", m.title, m.description, m.base_label,
                  m.audience_kind, m.audience_players, m.depicts_page_id AS "depicts_page_id?: Uuid",
                  m.scale_distance, m.scale_unit, m.view_x, m.view_y, m.view_zoom, m.created_at, m.updated_at
           FROM maps m
           WHERE m.universe_id = ?3
             AND (?1 OR m.audience_kind = 'all' OR (m.audience_kind = 'players'
                 AND EXISTS (SELECT 1 FROM json_each(m.audience_players) WHERE value = ?2)))
           ORDER BY m.title COLLATE NOCASE, m.id"#,
        viewer.is_dm,
        viewer.player,
        universe
    )
    .fetch_all(exec)
    .await
}

pub struct MapWrite<'a> {
    pub record: &'a MapRecord,
    pub by: Uuid,
    pub now: i64,
}

pub async fn insert_map(conn: &mut SqliteConnection, write: &MapWrite<'_>) -> Result<(), sqlx::Error> {
    let map = write.record;
    let stored = audience::store(&map.audience);
    let description = store_doc(map.description.as_ref());
    let (distance, unit) = map.scale.as_ref().map_or((None, None), |scale| {
        (Some(scale.distance), Some(scale.unit.as_str()))
    });
    let (x, y, zoom) = map.default_view.as_ref().map_or((None, None, None), |view| {
        (Some(view.x), Some(view.y), Some(view.zoom))
    });
    sqlx::query!(
        r#"INSERT INTO maps (id, universe_id, title, description, base_label, audience_kind, audience_players,
                             depicts_page_id, scale_distance, scale_unit, view_x, view_y, view_zoom,
                             created_at, created_by, updated_at, updated_by)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
        map.id,
        map.universe_id,
        map.title,
        description,
        map.base_label,
        stored.kind,
        stored.players,
        map.depicts,
        distance,
        unit,
        x,
        y,
        zoom,
        write.now,
        write.by,
        write.now,
        write.by
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Writes every changeable column of a map.
pub async fn update_map(conn: &mut SqliteConnection, write: &MapWrite<'_>) -> Result<(), sqlx::Error> {
    let map = write.record;
    let stored = audience::store(&map.audience);
    let description = store_doc(map.description.as_ref());
    let (distance, unit) = map.scale.as_ref().map_or((None, None), |scale| {
        (Some(scale.distance), Some(scale.unit.as_str()))
    });
    let (x, y, zoom) = map.default_view.as_ref().map_or((None, None, None), |view| {
        (Some(view.x), Some(view.y), Some(view.zoom))
    });
    sqlx::query!(
        r#"UPDATE maps SET title = ?, description = ?, base_label = ?, audience_kind = ?, audience_players = ?,
                  depicts_page_id = ?, scale_distance = ?, scale_unit = ?, view_x = ?, view_y = ?, view_zoom = ?,
                  updated_at = ?, updated_by = ?
           WHERE id = ?"#,
        map.title,
        description,
        map.base_label,
        stored.kind,
        stored.players,
        map.depicts,
        distance,
        unit,
        x,
        y,
        zoom,
        write.now,
        write.by,
        map.id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Marks a map changed (its parts changed).
pub async fn touch_map(conn: &mut SqliteConnection, id: Uuid, by: Uuid, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE maps SET updated_at = ?, updated_by = ? WHERE id = ?",
        now,
        by,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Deletes a map with its layers, groups, pins, areas and image rows; pins and areas elsewhere
/// that linked to it lose their link. Returns the ids of its images, whose files the caller
/// removes.
pub async fn delete_map(conn: &mut SqliteConnection, id: Uuid) -> Result<Option<Vec<Uuid>>, sqlx::Error> {
    let images = sqlx::query_scalar!(r#"SELECT id AS "id: Uuid" FROM map_images WHERE map_id = ?"#, id)
        .fetch_all(&mut *conn)
        .await?;
    // Pins and areas first: their group reference has no cascade (deleting a group alone narrows
    // them).
    sqlx::query!("DELETE FROM pins WHERE map_id = ?", id)
        .execute(&mut *conn)
        .await?;
    sqlx::query!("DELETE FROM map_areas WHERE map_id = ?", id)
        .execute(&mut *conn)
        .await?;
    let deleted = sqlx::query!("DELETE FROM maps WHERE id = ?", id)
        .execute(&mut *conn)
        .await?;
    Ok((deleted.rows_affected() > 0).then_some(images))
}

/// Another map as a link target, a depicting map or a map named in a field.
#[derive(Debug)]
pub struct CandidateRow {
    pub id: Uuid,
    pub title: String,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub universe_audience_kind: String,
    pub universe_audience_players: Option<String>,
    pub image_id: Option<Uuid>,
}

impl CandidateRow {
    pub fn into_candidate(self) -> Result<MapCandidate, ApiError> {
        Ok(MapCandidate {
            id: self.id,
            title: self.title,
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
            universe_audience: audience::load(
                &self.universe_audience_kind,
                self.universe_audience_players.as_deref(),
            )?,
            image: self.image_id,
        })
    }
}

/// The maps among `ids` the viewer may see (DMs: every one that exists).
pub async fn candidates(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    ids: &[Uuid],
) -> Result<Vec<CandidateRow>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = id_list(ids);
    sqlx::query_as!(
        CandidateRow,
        r#"SELECT m.id AS "id: Uuid", m.title, m.audience_kind, m.audience_players,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  (SELECT i.id FROM map_images i WHERE i.map_id = m.id AND i.layer_id IS NULL
                       AND i.status = 'ready') AS "image_id?: Uuid"
           FROM maps m JOIN universes u ON u.id = m.universe_id
           WHERE m.id IN (SELECT unhex(value) FROM json_each(?3))
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (m.audience_kind = 'all' OR (m.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(m.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        ids
    )
    .fetch_all(exec)
    .await
}

/// The pages whose sheets name a map (ADR-122), in or out of the trash.
pub async fn naming_pages(exec: impl SqliteExecutor<'_>, map: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT page_id AS "id: Uuid" FROM page_map_refs WHERE map_id = ?"#,
        map
    )
    .fetch_all(exec)
    .await
}

/// Which of `ids` name maps.
pub async fn existing(exec: impl SqliteExecutor<'_>, ids: &[Uuid]) -> Result<Vec<Uuid>, sqlx::Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = id_list(ids);
    sqlx::query_scalar!(
        r#"SELECT id AS "id: Uuid" FROM maps WHERE id IN (SELECT unhex(value) FROM json_each(?))"#,
        ids
    )
    .fetch_all(exec)
    .await
}

/// The maps depicting `page` that the viewer may see.
pub async fn depicting(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    page: Uuid,
) -> Result<Vec<CandidateRow>, sqlx::Error> {
    sqlx::query_as!(
        CandidateRow,
        r#"SELECT m.id AS "id: Uuid", m.title, m.audience_kind, m.audience_players,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  (SELECT i.id FROM map_images i WHERE i.map_id = m.id AND i.layer_id IS NULL
                       AND i.status = 'ready') AS "image_id?: Uuid"
           FROM maps m JOIN universes u ON u.id = m.universe_id
           WHERE m.depicts_page_id = ?3
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (m.audience_kind = 'all' OR (m.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(m.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        page
    )
    .fetch_all(exec)
    .await
}

#[derive(Debug)]
pub struct LayerRow {
    pub id: Uuid,
    pub map_id: Uuid,
    pub kind: String,
    pub name: String,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub default_on: bool,
    pub opacity: f64,
}

impl LayerRow {
    pub fn into_record(self) -> Result<LayerRecord, ApiError> {
        Ok(LayerRecord {
            id: self.id,
            map: self.map_id,
            kind: LayerKind::parse(&self.kind)
                .ok_or_else(|| ApiError::internal(format!("unknown layer kind {:?}", self.kind)))?,
            name: self.name,
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
            default_on: self.default_on,
            opacity: self.opacity,
        })
    }
}

/// A map's layers in order: all for DMs, those whose own audience admits the viewer for players
/// (the caller has checked the map).
pub async fn layers(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    map: Uuid,
) -> Result<Vec<LayerRow>, sqlx::Error> {
    sqlx::query_as!(
        LayerRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", kind, name, audience_kind, audience_players,
                  default_on AS "default_on: bool", opacity
           FROM map_layers l
           WHERE map_id = ?3
             AND (?1 OR l.audience_kind = 'all' OR (l.audience_kind = 'players'
                 AND EXISTS (SELECT 1 FROM json_each(l.audience_players) WHERE value = ?2)))
           ORDER BY position, id"#,
        viewer.is_dm,
        viewer.player,
        map
    )
    .fetch_all(exec)
    .await
}

pub async fn find_layer(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<LayerRow>, sqlx::Error> {
    sqlx::query_as!(
        LayerRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", kind, name, audience_kind, audience_players,
                  default_on AS "default_on: bool", opacity
           FROM map_layers WHERE id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

pub async fn insert_layer(
    conn: &mut SqliteConnection,
    layer: &LayerRecord,
    now: i64,
) -> Result<(), sqlx::Error> {
    let stored = audience::store(&layer.audience);
    let kind = layer.kind.key();
    sqlx::query!(
        r#"INSERT INTO map_layers (id, map_id, kind, name, audience_kind, audience_players, default_on, opacity,
                                   position, created_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?,
                   (SELECT coalesce(max(position), -1) + 1 FROM map_layers WHERE map_id = ?), ?)"#,
        layer.id,
        layer.map,
        kind,
        layer.name,
        stored.kind,
        stored.players,
        layer.default_on,
        layer.opacity,
        layer.map,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn update_layer(conn: &mut SqliteConnection, layer: &LayerRecord) -> Result<(), sqlx::Error> {
    let stored = audience::store(&layer.audience);
    sqlx::query!(
        r#"UPDATE map_layers SET name = ?, audience_kind = ?, audience_players = ?, default_on = ?, opacity = ?
           WHERE id = ?"#,
        layer.name,
        stored.kind,
        stored.players,
        layer.default_on,
        layer.opacity,
        layer.id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Deletes a layer; a floor takes its pins and areas with it. Returns its image ids, whose files
/// the caller removes.
pub async fn delete_layer(conn: &mut SqliteConnection, id: Uuid) -> Result<Vec<Uuid>, sqlx::Error> {
    let images = sqlx::query_scalar!(
        r#"SELECT id AS "id: Uuid" FROM map_images WHERE layer_id = ?"#,
        id
    )
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query!("DELETE FROM pins WHERE floor_id = ?", id)
        .execute(&mut *conn)
        .await?;
    sqlx::query!("DELETE FROM map_areas WHERE floor_id = ?", id)
        .execute(&mut *conn)
        .await?;
    sqlx::query!("DELETE FROM map_layers WHERE id = ?", id)
        .execute(&mut *conn)
        .await?;
    Ok(images)
}

/// Sets the order of a map's layers (`ids` must be exactly its layers).
pub async fn order_layers(conn: &mut SqliteConnection, map: Uuid, ids: &[Uuid]) -> Result<(), sqlx::Error> {
    for (position, id) in (0_i64..).zip(ids) {
        sqlx::query!(
            "UPDATE map_layers SET position = ? WHERE id = ? AND map_id = ?",
            position,
            id,
            map
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

#[derive(Debug)]
pub struct GroupRow {
    pub id: Uuid,
    pub map_id: Uuid,
    pub name: String,
    pub color: String,
    pub icon: String,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub default_on: bool,
}

impl GroupRow {
    pub fn into_record(self) -> Result<PinGroupRecord, ApiError> {
        Ok(PinGroupRecord {
            id: self.id,
            map: self.map_id,
            name: self.name,
            color: PinColor::parse(&self.color)
                .ok_or_else(|| ApiError::internal(format!("unknown pin colour {:?}", self.color)))?,
            icon: PinIcon::parse(&self.icon)
                .ok_or_else(|| ApiError::internal(format!("unknown pin icon {:?}", self.icon)))?,
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
            default_on: self.default_on,
        })
    }
}

/// A map's pin groups in order: all for DMs, those whose own audience admits the viewer for
/// players (the caller has checked the map).
pub async fn groups(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    map: Uuid,
) -> Result<Vec<GroupRow>, sqlx::Error> {
    sqlx::query_as!(
        GroupRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", name, color, icon, audience_kind, audience_players,
                  default_on AS "default_on: bool"
           FROM pin_groups g
           WHERE map_id = ?3
             AND (?1 OR g.audience_kind = 'all' OR (g.audience_kind = 'players'
                 AND EXISTS (SELECT 1 FROM json_each(g.audience_players) WHERE value = ?2)))
           ORDER BY position, id"#,
        viewer.is_dm,
        viewer.player,
        map
    )
    .fetch_all(exec)
    .await
}

pub async fn find_group(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<GroupRow>, sqlx::Error> {
    sqlx::query_as!(
        GroupRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", name, color, icon, audience_kind, audience_players,
                  default_on AS "default_on: bool"
           FROM pin_groups WHERE id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

pub async fn insert_group(
    conn: &mut SqliteConnection,
    group: &PinGroupRecord,
    now: i64,
) -> Result<(), sqlx::Error> {
    let stored = audience::store(&group.audience);
    let (color, icon) = (group.color.key(), group.icon.key());
    sqlx::query!(
        r#"INSERT INTO pin_groups (id, map_id, name, color, icon, audience_kind, audience_players, default_on,
                                   position, created_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?,
                   (SELECT coalesce(max(position), -1) + 1 FROM pin_groups WHERE map_id = ?), ?)"#,
        group.id,
        group.map,
        group.name,
        color,
        icon,
        stored.kind,
        stored.players,
        group.default_on,
        group.map,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn update_group(conn: &mut SqliteConnection, group: &PinGroupRecord) -> Result<(), sqlx::Error> {
    let stored = audience::store(&group.audience);
    let (color, icon) = (group.color.key(), group.icon.key());
    sqlx::query!(
        r#"UPDATE pin_groups SET name = ?, color = ?, icon = ?, audience_kind = ?, audience_players = ?,
                  default_on = ?
           WHERE id = ?"#,
        group.name,
        color,
        icon,
        stored.kind,
        stored.players,
        group.default_on,
        group.id
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn delete_group(conn: &mut SqliteConnection, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!("DELETE FROM pin_groups WHERE id = ?", id)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn order_groups(conn: &mut SqliteConnection, map: Uuid, ids: &[Uuid]) -> Result<(), sqlx::Error> {
    for (position, id) in (0_i64..).zip(ids) {
        sqlx::query!(
            "UPDATE pin_groups SET position = ? WHERE id = ? AND map_id = ?",
            position,
            id,
            map
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

#[derive(Debug)]
pub struct PinRow {
    pub id: Uuid,
    pub map_id: Uuid,
    pub x: f64,
    pub y: f64,
    pub label: String,
    pub show_label: bool,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub description: Option<String>,
    pub link_page_id: Option<Uuid>,
    pub link_map_id: Option<Uuid>,
    pub floor_id: Option<Uuid>,
    pub group_id: Option<Uuid>,
    pub audience_kind: String,
    pub audience_players: Option<String>,
}

/// A stored colour key; an unknown one is a bug, not the client's fault.
fn parse_color(key: Option<String>) -> Result<Option<PinColor>, ApiError> {
    key.map(|key| {
        PinColor::parse(&key).ok_or_else(|| ApiError::internal(format!("unknown pin colour {key:?}")))
    })
    .transpose()
}

/// A stored link: a page or a map (the table allows only one of them).
fn stored_link(page: Option<Uuid>, map: Option<Uuid>) -> Option<PinLink> {
    match (page, map) {
        (Some(page), _) => Some(PinLink::Page(page)),
        (None, Some(map)) => Some(PinLink::Map(map)),
        (None, None) => None,
    }
}

impl PinRow {
    pub fn into_record(self) -> Result<PinRecord, ApiError> {
        let icon = self
            .icon
            .map(|key| {
                PinIcon::parse(&key).ok_or_else(|| ApiError::internal(format!("unknown pin icon {key:?}")))
            })
            .transpose()?;
        Ok(PinRecord {
            id: self.id,
            map: self.map_id,
            x: self.x,
            y: self.y,
            label: self.label,
            show_label: self.show_label,
            icon,
            color: parse_color(self.color)?,
            description: stored_doc(self.description.as_deref(), Profile::PinDescription)?,
            link: stored_link(self.link_page_id, self.link_map_id),
            floor: self.floor_id,
            group: self.group_id,
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
        })
    }
}

/// A map's pins: all for DMs; for players those admitted by pin, group and floor (the caller has
/// checked the map). A pin whose group or floor row is gone is left out.
pub async fn pins(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    map: Uuid,
) -> Result<Vec<PinRow>, sqlx::Error> {
    sqlx::query_as!(
        PinRow,
        r#"SELECT p.id AS "id: Uuid", p.map_id AS "map_id: Uuid", p.x, p.y, p.label, p.show_label AS "show_label: bool",
                  p.icon, p.color, p.description, p.link_page_id AS "link_page_id?: Uuid",
                  p.link_map_id AS "link_map_id?: Uuid", p.floor_id AS "floor_id?: Uuid",
                  p.group_id AS "group_id?: Uuid", p.audience_kind, p.audience_players
           FROM pins p
           LEFT JOIN pin_groups g ON g.id = p.group_id
           LEFT JOIN map_layers f ON f.id = p.floor_id
           WHERE p.map_id = ?3
             AND (?1 OR (
                 (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?2)))
                 AND (p.group_id IS NULL OR g.audience_kind = 'all' OR (g.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(g.audience_players) WHERE value = ?2)))
                 AND (p.floor_id IS NULL OR (f.kind = 'floor' AND (f.audience_kind = 'all'
                     OR (f.audience_kind = 'players'
                         AND EXISTS (SELECT 1 FROM json_each(f.audience_players) WHERE value = ?2)))))))
           ORDER BY p.id"#,
        viewer.is_dm,
        viewer.player,
        map
    )
    .fetch_all(exec)
    .await
}

pub async fn find_pin(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<PinRow>, sqlx::Error> {
    sqlx::query_as!(
        PinRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", x, y, label, show_label AS "show_label: bool",
                  icon, color, description, link_page_id AS "link_page_id?: Uuid",
                  link_map_id AS "link_map_id?: Uuid", floor_id AS "floor_id?: Uuid",
                  group_id AS "group_id?: Uuid", audience_kind, audience_players
           FROM pins WHERE id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

fn link_columns(link: Option<PinLink>) -> (Option<Uuid>, Option<Uuid>) {
    match link {
        Some(PinLink::Page(page)) => (Some(page), None),
        Some(PinLink::Map(map)) => (None, Some(map)),
        None => (None, None),
    }
}

pub async fn insert_pin(conn: &mut SqliteConnection, pin: &PinRecord, now: i64) -> Result<(), sqlx::Error> {
    let stored = audience::store(&pin.audience);
    let description = store_doc(pin.description.as_ref());
    let (page, map) = link_columns(pin.link);
    let (icon, color) = (pin.icon.map(PinIcon::key), pin.color.map(PinColor::key));
    sqlx::query!(
        r#"INSERT INTO pins (id, map_id, x, y, label, show_label, icon, color, description, link_page_id,
                             link_map_id, floor_id, group_id, audience_kind, audience_players, created_at, updated_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
        pin.id,
        pin.map,
        pin.x,
        pin.y,
        pin.label,
        pin.show_label,
        icon,
        color,
        description,
        page,
        map,
        pin.floor,
        pin.group,
        stored.kind,
        stored.players,
        now,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn update_pin(conn: &mut SqliteConnection, pin: &PinRecord, now: i64) -> Result<(), sqlx::Error> {
    let stored = audience::store(&pin.audience);
    let description = store_doc(pin.description.as_ref());
    let (page, map) = link_columns(pin.link);
    let (icon, color) = (pin.icon.map(PinIcon::key), pin.color.map(PinColor::key));
    sqlx::query!(
        r#"UPDATE pins SET x = ?, y = ?, label = ?, show_label = ?, icon = ?, color = ?, description = ?,
                  link_page_id = ?, link_map_id = ?, floor_id = ?, group_id = ?, audience_kind = ?,
                  audience_players = ?, updated_at = ?
           WHERE id = ?"#,
        pin.x,
        pin.y,
        pin.label,
        pin.show_label,
        icon,
        color,
        description,
        page,
        map,
        pin.floor,
        pin.group,
        stored.kind,
        stored.players,
        now,
        pin.id
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn delete_pin(conn: &mut SqliteConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    let deleted = sqlx::query!("DELETE FROM pins WHERE id = ?", id)
        .execute(conn)
        .await?;
    Ok(deleted.rows_affected() > 0)
}

/// Every pin of a map, for writes that touch many (DMs only).
pub async fn all_pins(exec: impl SqliteExecutor<'_>, map: Uuid) -> Result<Vec<PinRow>, sqlx::Error> {
    sqlx::query_as!(
        PinRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", x, y, label, show_label AS "show_label: bool",
                  icon, color, description, link_page_id AS "link_page_id?: Uuid",
                  link_map_id AS "link_map_id?: Uuid", floor_id AS "floor_id?: Uuid",
                  group_id AS "group_id?: Uuid", audience_kind, audience_players
           FROM pins WHERE map_id = ? ORDER BY id"#,
        map
    )
    .fetch_all(exec)
    .await
}

/// Moves every pin of a map by the same factors (a new base image of another size keeps pins at
/// their relative positions).
pub async fn scale_pins(conn: &mut SqliteConnection, map: Uuid, x: f64, y: f64) -> Result<(), sqlx::Error> {
    sqlx::query!("UPDATE pins SET x = x * ?, y = y * ? WHERE map_id = ?", x, y, map)
        .execute(conn)
        .await?;
    Ok(())
}

/// A shape as stored: its wire JSON (ADR-134).
pub fn store_shape(shape: &AreaShape) -> String {
    serde_json::to_string(shape).expect("a shape serializes")
}

/// A stored shape, read strictly like a stored audience (ADR-013): a row that doesn't parse is a
/// bug, not something to work around (ADR-134).
pub fn read_shape(text: &str) -> Result<AreaShape, ApiError> {
    serde_json::from_str(text).map_err(ApiError::internal)
}

#[derive(Debug)]
pub struct AreaRow {
    pub id: Uuid,
    pub map_id: Uuid,
    pub shape: String,
    pub label: String,
    pub show_label: bool,
    pub color: Option<String>,
    pub description: Option<String>,
    pub link_page_id: Option<Uuid>,
    pub link_map_id: Option<Uuid>,
    pub floor_id: Option<Uuid>,
    pub group_id: Option<Uuid>,
    pub audience_kind: String,
    pub audience_players: Option<String>,
}

impl AreaRow {
    pub fn into_record(self) -> Result<AreaRecord, ApiError> {
        Ok(AreaRecord {
            id: self.id,
            map: self.map_id,
            shape: read_shape(&self.shape)?,
            label: self.label,
            show_label: self.show_label,
            color: parse_color(self.color)?,
            description: stored_doc(self.description.as_deref(), Profile::PinDescription)?,
            link: stored_link(self.link_page_id, self.link_map_id),
            floor: self.floor_id,
            group: self.group_id,
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
        })
    }
}

/// A map's areas: all for DMs; for players those admitted by area, group and floor (the caller
/// has checked the map). An area whose group or floor row is gone is left out.
pub async fn areas(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    map: Uuid,
) -> Result<Vec<AreaRow>, sqlx::Error> {
    sqlx::query_as!(
        AreaRow,
        r#"SELECT a.id AS "id: Uuid", a.map_id AS "map_id: Uuid", a.shape, a.label,
                  a.show_label AS "show_label: bool", a.color, a.description,
                  a.link_page_id AS "link_page_id?: Uuid", a.link_map_id AS "link_map_id?: Uuid",
                  a.floor_id AS "floor_id?: Uuid", a.group_id AS "group_id?: Uuid", a.audience_kind,
                  a.audience_players
           FROM map_areas a
           LEFT JOIN pin_groups g ON g.id = a.group_id
           LEFT JOIN map_layers f ON f.id = a.floor_id
           WHERE a.map_id = ?3
             AND (?1 OR (
                 (a.audience_kind = 'all' OR (a.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(a.audience_players) WHERE value = ?2)))
                 AND (a.group_id IS NULL OR g.audience_kind = 'all' OR (g.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(g.audience_players) WHERE value = ?2)))
                 AND (a.floor_id IS NULL OR (f.kind = 'floor' AND (f.audience_kind = 'all'
                     OR (f.audience_kind = 'players'
                         AND EXISTS (SELECT 1 FROM json_each(f.audience_players) WHERE value = ?2)))))))
           ORDER BY a.id"#,
        viewer.is_dm,
        viewer.player,
        map
    )
    .fetch_all(exec)
    .await
}

pub async fn find_area(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<AreaRow>, sqlx::Error> {
    sqlx::query_as!(
        AreaRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", shape, label, show_label AS "show_label: bool",
                  color, description, link_page_id AS "link_page_id?: Uuid",
                  link_map_id AS "link_map_id?: Uuid", floor_id AS "floor_id?: Uuid",
                  group_id AS "group_id?: Uuid", audience_kind, audience_players
           FROM map_areas WHERE id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

pub async fn insert_area(
    conn: &mut SqliteConnection,
    area: &AreaRecord,
    now: i64,
) -> Result<(), sqlx::Error> {
    let stored = audience::store(&area.audience);
    let shape = store_shape(&area.shape);
    let description = store_doc(area.description.as_ref());
    let (page, map) = link_columns(area.link);
    let color = area.color.map(PinColor::key);
    sqlx::query!(
        r#"INSERT INTO map_areas (id, map_id, shape, label, show_label, color, description, link_page_id,
                                  link_map_id, floor_id, group_id, audience_kind, audience_players,
                                  created_at, updated_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"#,
        area.id,
        area.map,
        shape,
        area.label,
        area.show_label,
        color,
        description,
        page,
        map,
        area.floor,
        area.group,
        stored.kind,
        stored.players,
        now,
        now
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn update_area(
    conn: &mut SqliteConnection,
    area: &AreaRecord,
    now: i64,
) -> Result<(), sqlx::Error> {
    let stored = audience::store(&area.audience);
    let shape = store_shape(&area.shape);
    let description = store_doc(area.description.as_ref());
    let (page, map) = link_columns(area.link);
    let color = area.color.map(PinColor::key);
    sqlx::query!(
        r#"UPDATE map_areas SET shape = ?, label = ?, show_label = ?, color = ?, description = ?,
                  link_page_id = ?, link_map_id = ?, floor_id = ?, group_id = ?, audience_kind = ?,
                  audience_players = ?, updated_at = ?
           WHERE id = ?"#,
        shape,
        area.label,
        area.show_label,
        color,
        description,
        page,
        map,
        area.floor,
        area.group,
        stored.kind,
        stored.players,
        now,
        area.id
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn delete_area(conn: &mut SqliteConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    let deleted = sqlx::query!("DELETE FROM map_areas WHERE id = ?", id)
        .execute(conn)
        .await?;
    Ok(deleted.rows_affected() > 0)
}

/// Every area of a map, for writes that touch many (DMs only).
pub async fn all_areas(exec: impl SqliteExecutor<'_>, map: Uuid) -> Result<Vec<AreaRow>, sqlx::Error> {
    sqlx::query_as!(
        AreaRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", shape, label, show_label AS "show_label: bool",
                  color, description, link_page_id AS "link_page_id?: Uuid",
                  link_map_id AS "link_map_id?: Uuid", floor_id AS "floor_id?: Uuid",
                  group_id AS "group_id?: Uuid", audience_kind, audience_players
           FROM map_areas WHERE map_id = ? ORDER BY id"#,
        map
    )
    .fetch_all(exec)
    .await
}

/// Reshapes every area of a map for a new base image of another size, `old` → `new` pixels, so
/// that areas keep their relative place (ADR-134). Like `scale_pins`, it isn't an edit and leaves
/// `updated_at` alone.
pub async fn scale_areas(
    conn: &mut SqliteConnection,
    map: Uuid,
    old: (u32, u32),
    new: (u32, u32),
) -> Result<(), ApiError> {
    let rows = sqlx::query!(
        r#"SELECT id AS "id: Uuid", shape FROM map_areas WHERE map_id = ? ORDER BY id"#,
        map
    )
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        let shape = store_shape(&read_shape(&row.shape)?.rescaled(old, new));
        sqlx::query!("UPDATE map_areas SET shape = ? WHERE id = ?", shape, row.id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// A map part linking to a page, with what decides who may see it.
#[derive(Debug)]
pub struct PlacementRow {
    pub map_id: Uuid,
    pub map_title: String,
    pub map_audience_kind: String,
    pub map_audience_players: Option<String>,
    pub universe_audience_kind: String,
    pub universe_audience_players: Option<String>,
    pub part_id: Uuid,
    pub label: String,
    pub audience_kind: String,
    pub audience_players: Option<String>,
    pub group_id: Option<Uuid>,
    pub group_audience_kind: Option<String>,
    pub group_audience_players: Option<String>,
    pub floor_id: Option<Uuid>,
    pub floor_kind: Option<String>,
    pub floor_audience_kind: Option<String>,
    pub floor_audience_players: Option<String>,
}

impl PlacementRow {
    pub fn into_candidate(self) -> Result<PlacementCandidate, ApiError> {
        // A group or floor that is named but gone (or a "floor" that is an overlay) hides the part.
        let group = match self.group_id {
            None => None,
            Some(_) => Some(match self.group_audience_kind.as_deref() {
                Some(kind) => audience::load(kind, self.group_audience_players.as_deref())?,
                None => Audience::Dm,
            }),
        };
        let floor = match self.floor_id {
            None => None,
            Some(_) => Some(
                match (self.floor_kind.as_deref(), self.floor_audience_kind.as_deref()) {
                    (Some("floor"), Some(kind)) => {
                        audience::load(kind, self.floor_audience_players.as_deref())?
                    }
                    _ => Audience::Dm,
                },
            ),
        };
        Ok(PlacementCandidate {
            map: MapCandidate {
                id: self.map_id,
                title: self.map_title,
                audience: audience::load(&self.map_audience_kind, self.map_audience_players.as_deref())?,
                universe_audience: audience::load(
                    &self.universe_audience_kind,
                    self.universe_audience_players.as_deref(),
                )?,
                image: None,
            },
            part_id: self.part_id,
            label: self.label,
            audience: audience::load(&self.audience_kind, self.audience_players.as_deref())?,
            group,
            floor,
        })
    }
}

/// Pins linking to `page` that the viewer may see (pin ∩ group ∩ floor ∩ map ∩ universe).
pub async fn placements(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    page: Uuid,
) -> Result<Vec<PlacementRow>, sqlx::Error> {
    sqlx::query_as!(
        PlacementRow,
        r#"SELECT m.id AS "map_id: Uuid", m.title AS map_title, m.audience_kind AS map_audience_kind,
                  m.audience_players AS map_audience_players,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  p.id AS "part_id: Uuid", p.label, p.audience_kind, p.audience_players,
                  p.group_id AS "group_id?: Uuid", g.audience_kind AS "group_audience_kind?",
                  g.audience_players AS "group_audience_players?",
                  p.floor_id AS "floor_id?: Uuid", f.kind AS "floor_kind?", f.audience_kind AS "floor_audience_kind?",
                  f.audience_players AS "floor_audience_players?"
           FROM pins p
           JOIN maps m ON m.id = p.map_id
           JOIN universes u ON u.id = m.universe_id
           LEFT JOIN pin_groups g ON g.id = p.group_id
           LEFT JOIN map_layers f ON f.id = p.floor_id
           WHERE p.link_page_id = ?3
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (m.audience_kind = 'all' OR (m.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(m.audience_players) WHERE value = ?2)))
                 AND (p.audience_kind = 'all' OR (p.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(p.audience_players) WHERE value = ?2)))
                 AND (p.group_id IS NULL OR g.audience_kind = 'all' OR (g.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(g.audience_players) WHERE value = ?2)))
                 AND (p.floor_id IS NULL OR (f.kind = 'floor' AND (f.audience_kind = 'all'
                     OR (f.audience_kind = 'players'
                         AND EXISTS (SELECT 1 FROM json_each(f.audience_players) WHERE value = ?2)))))))"#,
        viewer.is_dm,
        viewer.player,
        page
    )
    .fetch_all(exec)
    .await
}

/// Areas linking to `page` that the viewer may see (area ∩ group ∩ floor ∩ map ∩ universe).
pub async fn area_placements(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    page: Uuid,
) -> Result<Vec<PlacementRow>, sqlx::Error> {
    sqlx::query_as!(
        PlacementRow,
        r#"SELECT m.id AS "map_id: Uuid", m.title AS map_title, m.audience_kind AS map_audience_kind,
                  m.audience_players AS map_audience_players,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  a.id AS "part_id: Uuid", a.label, a.audience_kind, a.audience_players,
                  a.group_id AS "group_id?: Uuid", g.audience_kind AS "group_audience_kind?",
                  g.audience_players AS "group_audience_players?",
                  a.floor_id AS "floor_id?: Uuid", f.kind AS "floor_kind?", f.audience_kind AS "floor_audience_kind?",
                  f.audience_players AS "floor_audience_players?"
           FROM map_areas a
           JOIN maps m ON m.id = a.map_id
           JOIN universes u ON u.id = m.universe_id
           LEFT JOIN pin_groups g ON g.id = a.group_id
           LEFT JOIN map_layers f ON f.id = a.floor_id
           WHERE a.link_page_id = ?3
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (m.audience_kind = 'all' OR (m.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(m.audience_players) WHERE value = ?2)))
                 AND (a.audience_kind = 'all' OR (a.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(a.audience_players) WHERE value = ?2)))
                 AND (a.group_id IS NULL OR g.audience_kind = 'all' OR (g.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(g.audience_players) WHERE value = ?2)))
                 AND (a.floor_id IS NULL OR (f.kind = 'floor' AND (f.audience_kind = 'all'
                     OR (f.audience_kind = 'players'
                         AND EXISTS (SELECT 1 FROM json_each(f.audience_players) WHERE value = ?2)))))))"#,
        viewer.is_dm,
        viewer.player,
        page
    )
    .fetch_all(exec)
    .await
}

#[derive(Debug)]
pub struct ImageRow {
    pub id: Uuid,
    pub map_id: Uuid,
    pub layer_id: Option<Uuid>,
    pub width: i64,
    pub height: i64,
    pub format: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub created_at: i64,
}

impl ImageRow {
    pub fn into_record(self) -> Result<MapImageRecord, ApiError> {
        let size = |value: i64| u32::try_from(value).map_err(ApiError::internal);
        Ok(MapImageRecord {
            id: self.id,
            map: self.map_id,
            layer: self.layer_id,
            width: size(self.width)?,
            height: size(self.height)?,
            format: self
                .format
                .map(|key| {
                    ImageFormat::parse(&key)
                        .ok_or_else(|| ApiError::internal(format!("unknown image format {key:?}")))
                })
                .transpose()?,
            status: ImageStatus::parse(&self.status)
                .ok_or_else(|| ApiError::internal(format!("unknown image status {:?}", self.status)))?,
            error: self.error,
            created_at: datetime(self.created_at),
        })
    }
}

/// The images of a map and its layers: every one for DMs; for players the ready ones of the map
/// itself and of the layers whose audience admits them, as the file query decides (the caller has
/// checked the map; the projector checks each layer again, ADR-016).
pub async fn images(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    map: Uuid,
) -> Result<Vec<ImageRow>, sqlx::Error> {
    sqlx::query_as!(
        ImageRow,
        r#"SELECT i.id AS "id: Uuid", i.map_id AS "map_id: Uuid", i.layer_id AS "layer_id?: Uuid", i.width, i.height,
                  i.format, i.status, i.error, i.created_at
           FROM map_images i
           LEFT JOIN map_layers l ON l.id = i.layer_id AND l.map_id = i.map_id
           WHERE i.map_id = ?3
             AND (?1 OR (i.status = 'ready'
                 AND (i.layer_id IS NULL OR l.audience_kind = 'all' OR (l.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(l.audience_players) WHERE value = ?2)))))
           ORDER BY i.id"#,
        viewer.is_dm,
        viewer.player,
        map
    )
    .fetch_all(exec)
    .await
}

/// The ready base images of the given maps (for lists).
pub async fn base_images(exec: impl SqliteExecutor<'_>, maps: &[Uuid]) -> Result<Vec<ImageRow>, sqlx::Error> {
    if maps.is_empty() {
        return Ok(Vec::new());
    }
    let maps = id_list(maps);
    sqlx::query_as!(
        ImageRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", layer_id AS "layer_id?: Uuid", width, height, format,
                  status, error, created_at
           FROM map_images
           WHERE map_id IN (SELECT unhex(value) FROM json_each(?)) AND layer_id IS NULL AND status = 'ready'"#,
        maps
    )
    .fetch_all(exec)
    .await
}

pub async fn find_image(exec: impl SqliteExecutor<'_>, id: Uuid) -> Result<Option<ImageRow>, sqlx::Error> {
    sqlx::query_as!(
        ImageRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", layer_id AS "layer_id?: Uuid", width, height, format,
                  status, error, created_at
           FROM map_images WHERE id = ?"#,
        id
    )
    .fetch_optional(exec)
    .await
}

/// A ready image with the audiences that decide who may fetch its files.
#[derive(Debug)]
pub struct ImageAccessRow {
    pub id: Uuid,
    pub map_id: Uuid,
    pub layer_id: Option<Uuid>,
    pub width: i64,
    pub height: i64,
    pub format: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub created_at: i64,
    pub universe_audience_kind: String,
    pub universe_audience_players: Option<String>,
    pub map_audience_kind: String,
    pub map_audience_players: Option<String>,
    pub layer_audience_kind: Option<String>,
    pub layer_audience_players: Option<String>,
}

pub struct ImageAccess {
    pub image: MapImageRecord,
    pub universe: Audience,
    pub map: Audience,
    pub layer: Option<Audience>,
}

impl ImageAccessRow {
    pub fn into_access(self) -> Result<ImageAccess, ApiError> {
        let layer = match self.layer_id {
            None => None,
            // A layer image whose layer row is gone is hidden from everyone.
            Some(_) => Some(match self.layer_audience_kind.as_deref() {
                Some(kind) => audience::load(kind, self.layer_audience_players.as_deref())?,
                None => Audience::Dm,
            }),
        };
        Ok(ImageAccess {
            universe: audience::load(
                &self.universe_audience_kind,
                self.universe_audience_players.as_deref(),
            )?,
            map: audience::load(&self.map_audience_kind, self.map_audience_players.as_deref())?,
            layer,
            image: ImageRow {
                id: self.id,
                map_id: self.map_id,
                layer_id: self.layer_id,
                width: self.width,
                height: self.height,
                format: self.format,
                status: self.status,
                error: self.error,
                created_at: self.created_at,
            }
            .into_record()?,
        })
    }
}

/// A ready image, if the viewer may see its owner: universe ∩ map, ∩ layer for a layer's image.
pub async fn image_access(
    exec: impl SqliteExecutor<'_>,
    viewer: &ViewerKey,
    id: Uuid,
) -> Result<Option<ImageAccessRow>, sqlx::Error> {
    sqlx::query_as!(
        ImageAccessRow,
        r#"SELECT i.id AS "id: Uuid", i.map_id AS "map_id: Uuid", i.layer_id AS "layer_id?: Uuid", i.width, i.height,
                  i.format, i.status, i.error, i.created_at,
                  u.audience_kind AS universe_audience_kind, u.audience_players AS universe_audience_players,
                  m.audience_kind AS map_audience_kind, m.audience_players AS map_audience_players,
                  l.audience_kind AS "layer_audience_kind?", l.audience_players AS "layer_audience_players?"
           FROM map_images i
           JOIN maps m ON m.id = i.map_id
           JOIN universes u ON u.id = m.universe_id
           LEFT JOIN map_layers l ON l.id = i.layer_id AND l.map_id = i.map_id
           WHERE i.id = ?3 AND i.status = 'ready'
             AND (?1 OR (
                 (u.audience_kind = 'all' OR (u.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(u.audience_players) WHERE value = ?2)))
                 AND (m.audience_kind = 'all' OR (m.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(m.audience_players) WHERE value = ?2)))
                 AND (i.layer_id IS NULL OR l.audience_kind = 'all' OR (l.audience_kind = 'players'
                     AND EXISTS (SELECT 1 FROM json_each(l.audience_players) WHERE value = ?2)))))"#,
        viewer.is_dm,
        viewer.player,
        id
    )
    .fetch_optional(exec)
    .await
}

pub struct ImageWrite {
    pub id: Uuid,
    pub map: Uuid,
    pub layer: Option<Uuid>,
    pub width: u32,
    pub height: u32,
    pub by: Uuid,
    pub now: i64,
}

/// Records a new upload as processing. Returns the ids of the owner's earlier uploads that never
/// became ready (processing or failed): they are superseded and deleted here.
pub async fn insert_image(conn: &mut SqliteConnection, image: &ImageWrite) -> Result<Vec<Uuid>, sqlx::Error> {
    let superseded = sqlx::query_scalar!(
        r#"SELECT id AS "id: Uuid" FROM map_images
           WHERE map_id = ? AND layer_id IS ? AND status != 'ready'"#,
        image.map,
        image.layer
    )
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query!(
        "DELETE FROM map_images WHERE map_id = ? AND layer_id IS ? AND status != 'ready'",
        image.map,
        image.layer
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO map_images (id, map_id, layer_id, width, height, format, status, error, created_at, created_by)
           VALUES (?, ?, ?, ?, ?, NULL, 'processing', NULL, ?, ?)"#,
        image.id,
        image.map,
        image.layer,
        image.width,
        image.height,
        image.now,
        image.by
    )
    .execute(&mut *conn)
    .await?;
    Ok(superseded)
}

/// Makes a processed image its owner's ready one, with the format and size of the files it got
/// (upright, so a turned photo has its sides swapped from the header's). Returns the image it
/// replaced, if any, whose files the caller removes after commit. `None` when the upload was
/// superseded or its owner deleted meanwhile.
pub async fn mark_ready(
    conn: &mut SqliteConnection,
    id: Uuid,
    built: &Built,
) -> Result<Option<Option<ImageRow>>, sqlx::Error> {
    let Some(row) = sqlx::query_as!(
        ImageRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", layer_id AS "layer_id?: Uuid", width, height, format,
                  status, error, created_at
           FROM map_images WHERE id = ? AND status = 'processing'"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let previous = sqlx::query_as!(
        ImageRow,
        r#"SELECT id AS "id: Uuid", map_id AS "map_id: Uuid", layer_id AS "layer_id?: Uuid", width, height, format,
                  status, error, created_at
           FROM map_images WHERE map_id = ? AND layer_id IS ? AND status = 'ready'"#,
        row.map_id,
        row.layer_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(previous) = &previous {
        sqlx::query!("DELETE FROM map_images WHERE id = ?", previous.id)
            .execute(&mut *conn)
            .await?;
    }
    let format = built.format.key();
    sqlx::query!(
        "UPDATE map_images SET status = 'ready', format = ?, width = ?, height = ? WHERE id = ?",
        format,
        built.width,
        built.height,
        id
    )
    .execute(&mut *conn)
    .await?;
    Ok(Some(previous))
}

/// Records why processing failed (the DM sees it until the next upload).
pub async fn mark_failed(conn: &mut SqliteConnection, id: Uuid, error: &str) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE map_images SET status = 'failed', error = ? WHERE id = ? AND status = 'processing'",
        error,
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Counts a start of processing, before the decode: one that takes the server down is noticed at
/// the next start.
pub async fn count_attempt(conn: &mut SqliteConnection, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE map_images SET attempts = attempts + 1 WHERE id = ? AND status = 'processing'",
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Takes back an attempt that a shutdown stopped: it says nothing about the image.
pub async fn uncount_attempt(conn: &mut SqliteConnection, id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE map_images SET attempts = max(attempts - 1, 0) WHERE id = ? AND status = 'processing'",
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Uploads still being processed (to resume at startup), with how often processing has started.
pub async fn processing(exec: impl SqliteExecutor<'_>) -> Result<Vec<(Uuid, i64)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT id AS "id: Uuid", attempts FROM map_images WHERE status = 'processing' ORDER BY id"#
    )
    .fetch_all(exec)
    .await?;
    Ok(rows.into_iter().map(|row| (row.id, row.attempts)).collect())
}

/// Every image id that has files or will have them (ready or processing).
pub async fn live_images(exec: impl SqliteExecutor<'_>) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT id AS "id: Uuid" FROM map_images WHERE status != 'failed'"#)
        .fetch_all(exec)
        .await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use loreforge_domain::maps::{AreaShape, MapPoint};
    use proptest::prelude::*;

    use super::{read_shape, store_shape};

    /// Any finite coordinate, including the long fractions rescaling and the browser produce.
    fn coordinate() -> impl Strategy<Value = f64> {
        prop_oneof![
            proptest::num::f64::NORMAL | proptest::num::f64::SUBNORMAL | proptest::num::f64::ZERO,
            (0.0..10_000.0_f64),
            (0_u32..10_000).prop_map(f64::from),
        ]
    }

    fn shape() -> impl Strategy<Value = AreaShape> {
        prop_oneof![
            proptest::collection::vec((coordinate(), coordinate()), 0..12).prop_map(|points| {
                AreaShape::Polygon {
                    points: points.into_iter().map(|(x, y)| MapPoint { x, y }).collect(),
                }
            }),
            (coordinate(), coordinate(), coordinate(), coordinate())
                .prop_map(|(x, y, width, height)| AreaShape::Rectangle { x, y, width, height }),
            (coordinate(), coordinate(), coordinate()).prop_map(|(x, y, radius)| AreaShape::Circle {
                x,
                y,
                radius
            }),
        ]
    }

    proptest! {
        /// A stored shape reads back bit for bit (serde_json's `float_roundtrip`, ADR-134), so an
        /// edit that leaves the shape alone never moves it.
        #[test]
        fn stored_shapes_read_back_exactly(shape in shape()) {
            let read = read_shape(&store_shape(&shape)).unwrap();
            prop_assert_eq!(&read, &shape);
            prop_assert_eq!(store_shape(&read), store_shape(&shape));
        }
    }
}
