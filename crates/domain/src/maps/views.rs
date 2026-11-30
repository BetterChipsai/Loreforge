//! Map views and their projectors (INV-2 to INV-5).
//!
//! Hidden layers, groups, pins and areas are left out entirely, like missing ones. DM-only facts
//! (audiences, stored links, processing state, "Still hidden") travel in `dm` blocks that are only
//! filled for a DM (ADR-015).

use std::collections::{BTreeSet, HashMap};

use serde::Serialize;
use time::OffsetDateTime;
use uuid::Uuid;

use super::model::{
    AreaRecord, AreaShape, ImageStatus, LayerKind, LayerRecord, MapCandidate, MapImageRecord, MapRecord,
    MapScale, MapViewport, PinColor, PinGroupRecord, PinIcon, PinLink, PinRecord,
};
use super::tiles::{TileLayout, native_zoom};
use crate::accounts::NotPermitted;
use crate::assets::ImageFormat;
use crate::audience::Audience;
use crate::pages::{
    MentionCandidate, MentionStatus, MentionStatusView, MentionTargetView, PageLinkView, SecretBlockView,
    UniverseLinkView, effective_audience, excerpt, page_visible,
};
use crate::richtext::{self, Doc, extract_refs, extract_text_units, mentioned_pages};
use crate::universes::UniverseRecord;
use crate::viewer::Viewer;
use crate::visibility::Projected;

/// A map's effective audience: its own, narrowed by its universe (INV-3).
pub fn map_audience(universe: &Audience, map: &Audience) -> Audience {
    map.intersect(universe)
}

/// Whether `viewer` may see a map.
pub fn map_visible(viewer: &Viewer, universe: &Audience, map: &Audience) -> bool {
    map_audience(universe, map).admits(viewer)
}

/// A pin's or area's effective audience: part ∩ group ∩ floor ∩ map ∩ universe (SPEC §8). `map` is
/// the map's effective audience.
pub fn pin_audience(
    map: &Audience,
    group: Option<&Audience>,
    floor: Option<&Audience>,
    pin: &Audience,
) -> Audience {
    let mut effective = pin.intersect(map);
    for container in [group, floor].into_iter().flatten() {
        effective = effective.intersect(container);
    }
    effective
}

/// A map the viewer can see, by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MapLinkView {
    pub id: Uuid,
    pub title: String,
}

/// A ready map or layer image: its files are `/map-images/{id}/thumb`, and `/image` or
/// `/tiles/{z}/{x}/{y}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MapImageView {
    pub id: Uuid,
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
    /// The zoom at which one image pixel is one screen pixel, when zoom 0 shows the longer side in
    /// about 256 px.
    pub native_zoom: u8,
    /// Served as 256 px tiles for zooms `0..=nativeZoom`; otherwise as one image.
    pub tiled: bool,
}

/// An upload being processed, or one that failed (DM only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PendingImageView {
    pub id: Uuid,
    pub status: ImageStatus,
    /// Percent done, while processing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    /// Why it failed (an error code).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub width: u32,
    pub height: u32,
}

/// The audiences of a layer, group or summary, for the DM's editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SlotDmView {
    pub audience: Audience,
    pub effective_audience: Audience,
    /// A newer image being processed, or one that failed (layers only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_image: Option<PendingImageView>,
}

/// A floor or overlay the viewer can see.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct LayerView {
    pub id: Uuid,
    pub kind: LayerKind,
    pub name: String,
    /// Overlays: shown when the map opens. Floors: the first such floor opens instead of the base
    /// image.
    pub default_on: bool,
    /// Overlays' opacity, 0–1 (floors are always 1).
    pub opacity: f64,
    /// Absent until an image is uploaded and processed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<MapImageView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dm: Option<SlotDmView>,
}

/// A pin group the viewer can see: a legend toggle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PinGroupView {
    pub id: Uuid,
    pub name: String,
    pub color: PinColor,
    pub icon: PinIcon,
    pub default_on: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dm: Option<SlotDmView>,
}

/// What only DMs see about a pin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PinDmView {
    pub audience: Audience,
    /// pin ∩ group ∩ floor ∩ map ∩ universe.
    pub effective_audience: Audience,
    /// The stored link, also when its target is hidden from players or in the trash.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<PinLink>,
    /// How the link's target looks from the pin: narrower (some who see the pin can't follow it),
    /// in the trash, or gone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_status: Option<MentionStatus>,
    /// Mentions in the description, with the same statuses.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<MentionStatusView>,
}

/// A pin the viewer can see.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PinView {
    pub id: Uuid,
    /// Base-image pixels, origin top-left.
    pub x: f64,
    pub y: f64,
    pub label: String,
    pub show_label: bool,
    /// Absent: the group's, or the default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<PinIcon>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<PinColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<Doc>,
    /// The floor it sits on; absent: the base image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub floor_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<Uuid>,
    /// The linked page, while the viewer can see it (also for the hover card).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_page: Option<MentionTargetView>,
    /// The linked map, while the viewer can see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_map: Option<MapLinkView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dm: Option<PinDmView>,
}

/// What only DMs see about an area: the same as for a pin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AreaDmView {
    pub audience: Audience,
    /// area ∩ group ∩ floor ∩ map ∩ universe.
    pub effective_audience: Audience,
    /// The stored link, also when its target is hidden from players or in the trash.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<PinLink>,
    /// How the link's target looks from the area: narrower (some who see the area can't follow
    /// it), in the trash, or gone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_status: Option<MentionStatus>,
    /// Mentions in the description, with the same statuses.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<MentionStatusView>,
}

/// An area the viewer can see (ADR-134): a part of the map drawn as a polygon, a rectangle or a
/// circle, which behaves like a pin.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AreaView {
    pub id: Uuid,
    pub shape: AreaShape,
    pub label: String,
    pub show_label: bool,
    /// Absent: the group's, or the default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<PinColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<Doc>,
    /// The floor it lies on; absent: the base image.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub floor_id: Option<Uuid>,
    /// Its pin group, whose legend toggle shows and hides it too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<Uuid>,
    /// The linked page, while the viewer can see it (also for the hover card).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_page: Option<MentionTargetView>,
    /// The linked map, while the viewer can see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_map: Option<MapLinkView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dm: Option<AreaDmView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub enum MapHiddenKind {
    Map,
    Layer,
    Group,
    Pin,
    Area,
    SecretBlock,
}

/// A part of the map that not every player can see (the DM's "Still hidden" list). Parts that
/// merely inherit a narrower container are left out: the container is listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MapHiddenView {
    pub kind: MapHiddenKind,
    pub id: Uuid,
    /// The layer's or group's name, the pin's or area's label, or the secret block's label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The start of a hidden secret block's text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    pub audience: Audience,
    pub effective_audience: Audience,
}

/// What only DMs see about a map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MapDmView {
    pub audience: Audience,
    /// The map's audience narrowed by its universe's.
    pub effective_audience: Audience,
    pub universe_audience: Audience,
    /// The stored depicted page, even if players can't see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depicts_page_id: Option<Uuid>,
    /// A newer base image being processed, or one that failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_image: Option<PendingImageView>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    /// Secret blocks in the description, with their effective audiences.
    pub secret_blocks: Vec<SecretBlockView>,
    /// Mentions in the description and their status.
    pub mentions: Vec<MentionStatusView>,
    pub still_hidden: Vec<MapHiddenView>,
}

/// A map as one viewer may see it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MapView {
    pub id: Uuid,
    pub universe: UniverseLinkView,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<Doc>,
    /// What the legend calls the base image when there are floors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_label: Option<String>,
    /// The region or site the map shows, if the viewer can see it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depicts: Option<PageLinkView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<MapScale>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_view: Option<MapViewport>,
    /// Absent until an image is uploaded and processed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<MapImageView>,
    /// Floors and overlays the viewer can see, in order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<LayerView>,
    /// Pin groups the viewer can see, in order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<PinGroupView>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<PinView>,
    /// Areas the viewer can see, by id (the web app picks the drawing order).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<AreaView>,
    /// Pages mentioned in the visible descriptions that the viewer can see, for previews.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<MentionTargetView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dm: Option<MapDmView>,
}

/// A map in a universe's list of maps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MapSummaryView {
    pub id: Uuid,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depicts: Option<PageLinkView>,
    /// The base image, for its thumbnail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<MapImageView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dm: Option<SlotDmView>,
}

/// A visible pin that links to a page, as that page lists it ("On maps").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct PinPlacementView {
    pub map: MapLinkView,
    pub pin_id: Uuid,
    pub label: String,
}

/// A visible area that links to a page, as that page lists it ("On maps").
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AreaPlacementView {
    pub map: MapLinkView,
    pub area_id: Uuid,
    pub label: String,
}

/// A map part (a pin or an area) linking to a page, with what decides whether a viewer may see it.
#[derive(Debug, Clone)]
pub struct PlacementCandidate {
    pub map: MapCandidate,
    pub part_id: Uuid,
    pub label: String,
    pub audience: Audience,
    /// The audience of its group and its floor, if it has them. A group or floor that has to be
    /// there but isn't is passed as DM-only.
    pub group: Option<Audience>,
    pub floor: Option<Audience>,
}

/// Everything around a map that its view needs.
pub struct MapContext<'a> {
    pub universe: &'a UniverseRecord,
    /// Every image of the map and its layers: ready, processing and failed.
    pub images: &'a [MapImageRecord],
    /// The map's layers and groups, in order.
    pub layers: &'a [LayerRecord],
    pub groups: &'a [PinGroupRecord],
    pub pins: &'a [PinRecord],
    /// The map's areas (for players, those the SQL filter admitted).
    pub areas: &'a [AreaRecord],
    /// Pages the map names (what it depicts, its pins' and areas' links, mentions in its
    /// descriptions) that exist, in or out of the trash.
    pub pages: &'a [MentionCandidate],
    /// Maps its pins and areas link to that exist.
    pub maps: &'a [MapCandidate],
    /// Percent done of images being processed.
    pub progress: &'a HashMap<Uuid, u8>,
}

fn image_view(image: &MapImageRecord) -> Option<MapImageView> {
    let format = image.format.filter(|_| image.status == ImageStatus::Ready)?;
    Some(MapImageView {
        id: image.id,
        width: image.width,
        height: image.height,
        format,
        native_zoom: native_zoom(image.width, image.height),
        tiled: TileLayout::for_image(image.width, image.height).is_some(),
    })
}

/// The ready image of a map (`layer: None`) or layer.
fn current(images: &[MapImageRecord], layer: Option<Uuid>) -> Option<&MapImageRecord> {
    images
        .iter()
        .filter(|image| image.layer == layer && image.status == ImageStatus::Ready)
        .max_by_key(|image| image.id)
}

/// The newest upload of a map or layer that isn't ready: processing, or failed.
fn pending(
    images: &[MapImageRecord],
    layer: Option<Uuid>,
    progress: &HashMap<Uuid, u8>,
) -> Option<PendingImageView> {
    let newest_ready = current(images, layer).map(|image| image.id);
    images
        .iter()
        .filter(|image| image.layer == layer && image.status != ImageStatus::Ready)
        .filter(|image| newest_ready.is_none_or(|ready| image.id > ready))
        .max_by_key(|image| image.id)
        .map(|image| PendingImageView {
            id: image.id,
            status: image.status,
            progress: (image.status == ImageStatus::Processing)
                .then(|| progress.get(&image.id).copied().unwrap_or(0)),
            error: image.error.clone(),
            width: image.width,
            height: image.height,
        })
}

fn mention_target(target: &MentionCandidate) -> MentionTargetView {
    MentionTargetView {
        id: target.node.id,
        title: target.node.title.clone(),
        slug: target.node.slug.clone(),
        kind: target.node.kind,
        summary: target.summary.clone(),
        image: target.image.clone(),
    }
}

/// How a reference from a slot with effective audience `slot` to a page looks to the DM.
fn page_status(slot: &Audience, target: Option<&MentionCandidate>) -> MentionStatus {
    match target {
        None => MentionStatus::Missing,
        Some(target) if target.node.deleted => MentionStatus::Deleted,
        Some(target) => {
            let reach = effective_audience(&target.universe_audience, &target.node.audience);
            if slot.is_within(&reach) {
                MentionStatus::Ok
            } else {
                MentionStatus::Narrower
            }
        }
    }
}

fn mention_statuses(
    doc: Option<&Doc>,
    container: &Audience,
    pages: &HashMap<Uuid, &MentionCandidate>,
) -> Vec<MentionStatusView> {
    let Some(doc) = doc else { return Vec::new() };
    crate::sheets::merge_refs(extract_refs(doc))
        .into_iter()
        .map(|mention| MentionStatusView {
            page_id: mention.target,
            status: page_status(
                &Audience::narrow(mention.slot.as_ref(), container),
                pages.get(&mention.target).copied(),
            ),
        })
        .collect()
}

/// Projects a map for `viewer`. `None` when the viewer may not see it, which the caller answers
/// exactly like a missing map (INV-4).
pub fn project_map(viewer: &Viewer, map: &MapRecord, ctx: &MapContext<'_>) -> Option<Projected<MapView>> {
    let universe = ctx.universe;
    if map.universe_id != universe.id || !map_visible(viewer, &universe.audience, &map.audience) {
        return None;
    }
    let map_effective = map_audience(&universe.audience, &map.audience);

    let pages: HashMap<Uuid, &MentionCandidate> = ctx.pages.iter().map(|page| (page.node.id, page)).collect();
    let page_shown = |id: Uuid| {
        pages.get(&id).is_some_and(|page| {
            page_visible(
                viewer,
                &page.universe_audience,
                &page.node.audience,
                page.node.deleted,
            )
        })
    };
    let maps: HashMap<Uuid, &MapCandidate> = ctx.maps.iter().map(|other| (other.id, other)).collect();

    let description = map
        .description
        .as_ref()
        .map(|doc| richtext::project(doc, viewer, &map_effective, &page_shown))
        .filter(|doc| !doc.is_blank());

    let layer_audience: HashMap<Uuid, (LayerKind, Audience)> = ctx
        .layers
        .iter()
        .filter(|layer| layer.map == map.id)
        .map(|layer| (layer.id, (layer.kind, layer.audience.intersect(&map_effective))))
        .collect();
    let layers: Vec<LayerView> = ctx
        .layers
        .iter()
        .filter(|layer| layer.map == map.id)
        .filter_map(|layer| {
            let (_, effective) = &layer_audience[&layer.id];
            effective.admits(viewer).then(|| LayerView {
                id: layer.id,
                kind: layer.kind,
                name: layer.name.clone(),
                default_on: layer.default_on,
                opacity: if layer.kind == LayerKind::Overlay {
                    layer.opacity
                } else {
                    1.0
                },
                image: current(ctx.images, Some(layer.id)).and_then(image_view),
                dm: viewer.is_dm().then(|| SlotDmView {
                    audience: layer.audience.clone(),
                    effective_audience: effective.clone(),
                    pending_image: pending(ctx.images, Some(layer.id), ctx.progress),
                }),
            })
        })
        .collect();

    let group_audience: HashMap<Uuid, Audience> = ctx
        .groups
        .iter()
        .filter(|group| group.map == map.id)
        .map(|group| (group.id, group.audience.intersect(&map_effective)))
        .collect();
    let groups: Vec<PinGroupView> = ctx
        .groups
        .iter()
        .filter(|group| group.map == map.id)
        .filter_map(|group| {
            let effective = &group_audience[&group.id];
            effective.admits(viewer).then(|| PinGroupView {
                id: group.id,
                name: group.name.clone(),
                color: group.color,
                icon: group.icon,
                default_on: group.default_on,
                dm: viewer.is_dm().then(|| SlotDmView {
                    audience: group.audience.clone(),
                    effective_audience: effective.clone(),
                    pending_image: None,
                }),
            })
        })
        .collect();

    // A map part's containers: its group and its floor. One that is named but missing (or not a
    // floor) hides the part, so a broken reference fails closed.
    let containers = |group: Option<Uuid>, floor: Option<Uuid>| -> (Option<Audience>, Option<Audience>) {
        let group = group.map(|id| group_audience.get(&id).cloned().unwrap_or(Audience::Dm));
        let floor = floor.map(|id| match layer_audience.get(&id) {
            Some((LayerKind::Floor, audience)) => audience.clone(),
            _ => Audience::Dm,
        });
        (group, floor)
    };
    // Where a part's link leads, as far as the viewer may follow it: a hidden page or map leaves
    // only the part's own label and description (INV-5).
    let link_view = |link: Option<PinLink>| -> (Option<MentionTargetView>, Option<MapLinkView>) {
        let link_page = match link {
            Some(PinLink::Page(id)) if page_shown(id) => pages.get(&id).map(|page| mention_target(page)),
            _ => None,
        };
        let link_map = match link {
            Some(PinLink::Map(id)) => maps
                .get(&id)
                .filter(|other| map_visible(viewer, &other.universe_audience, &other.audience))
                .map(|other| MapLinkView {
                    id: other.id,
                    title: other.title.clone(),
                }),
            _ => None,
        };
        (link_page, link_map)
    };
    // How a link from a part with effective audience `effective` looks to the DM.
    let link_status = |effective: &Audience, link: PinLink| -> MentionStatus {
        match link {
            PinLink::Page(id) => page_status(effective, pages.get(&id).copied()),
            PinLink::Map(id) => match maps.get(&id) {
                None => MentionStatus::Missing,
                Some(other) => {
                    if effective.is_within(&map_audience(&other.universe_audience, &other.audience)) {
                        MentionStatus::Ok
                    } else {
                        MentionStatus::Narrower
                    }
                }
            },
        }
    };

    let mut shown_mentions: BTreeSet<Uuid> = description.as_ref().map(mentioned_pages).unwrap_or_default();
    let mut pins: Vec<PinView> = Vec::new();
    let mut pin_effective: Vec<(&PinRecord, Audience, Audience)> = Vec::new();
    for pin in ctx.pins.iter().filter(|pin| pin.map == map.id) {
        let (group, floor) = containers(pin.group, pin.floor);
        let container = pin_audience(
            &map_effective,
            group.as_ref(),
            floor.as_ref(),
            &Audience::AllPlayers,
        );
        let effective = pin.audience.intersect(&container);
        pin_effective.push((pin, container, effective.clone()));
        if !effective.admits(viewer) {
            continue;
        }
        let description = pin
            .description
            .as_ref()
            .map(|doc| richtext::project(doc, viewer, &effective, &page_shown))
            .filter(|doc| !doc.is_blank());
        if let Some(doc) = &description {
            shown_mentions.extend(mentioned_pages(doc));
        }
        let (link_page, link_map) = link_view(pin.link);
        let dm = viewer.is_dm().then(|| PinDmView {
            audience: pin.audience.clone(),
            effective_audience: effective.clone(),
            link: pin.link,
            link_status: pin.link.map(|link| link_status(&effective, link)),
            mentions: mention_statuses(pin.description.as_ref(), &effective, &pages),
        });
        pins.push(PinView {
            id: pin.id,
            x: pin.x,
            y: pin.y,
            label: pin.label.clone(),
            show_label: pin.show_label,
            icon: pin.icon,
            color: pin.color,
            description,
            floor_id: pin.floor,
            group_id: pin.group,
            link_page,
            link_map,
            dm,
        });
    }
    pins.sort_by_key(|pin| pin.id);

    let mut areas: Vec<AreaView> = Vec::new();
    let mut area_effective: Vec<(&AreaRecord, Audience, Audience)> = Vec::new();
    for area in ctx.areas.iter().filter(|area| area.map == map.id) {
        let (group, floor) = containers(area.group, area.floor);
        let container = pin_audience(
            &map_effective,
            group.as_ref(),
            floor.as_ref(),
            &Audience::AllPlayers,
        );
        let effective = area.audience.intersect(&container);
        area_effective.push((area, container, effective.clone()));
        if !effective.admits(viewer) {
            continue;
        }
        let description = area
            .description
            .as_ref()
            .map(|doc| richtext::project(doc, viewer, &effective, &page_shown))
            .filter(|doc| !doc.is_blank());
        if let Some(doc) = &description {
            shown_mentions.extend(mentioned_pages(doc));
        }
        let (link_page, link_map) = link_view(area.link);
        let dm = viewer.is_dm().then(|| AreaDmView {
            audience: area.audience.clone(),
            effective_audience: effective.clone(),
            link: area.link,
            link_status: area.link.map(|link| link_status(&effective, link)),
            mentions: mention_statuses(area.description.as_ref(), &effective, &pages),
        });
        areas.push(AreaView {
            id: area.id,
            shape: area.shape.clone(),
            label: area.label.clone(),
            show_label: area.show_label,
            color: area.color,
            description,
            floor_id: area.floor,
            group_id: area.group,
            link_page,
            link_map,
            dm,
        });
    }
    areas.sort_by_key(|area| area.id);

    let mut mentions: Vec<MentionTargetView> = shown_mentions
        .into_iter()
        .filter(|id| page_shown(*id))
        .filter_map(|id| pages.get(&id).map(|page| mention_target(page)))
        .collect();
    mentions.sort_by_key(|target| target.id);

    let depicts = map
        .depicts
        .filter(|id| page_shown(*id))
        .and_then(|id| pages.get(&id))
        .map(|page| PageLinkView::from_node(&page.node));

    let dm = viewer.is_dm().then(|| {
        let mut still_hidden = Vec::new();
        if map_effective != Audience::AllPlayers {
            still_hidden.push(MapHiddenView {
                kind: MapHiddenKind::Map,
                id: map.id,
                label: None,
                excerpt: None,
                audience: map.audience.clone(),
                effective_audience: map_effective.clone(),
            });
        }
        let mut secret_blocks = Vec::new();
        if let Some(doc) = &map.description {
            for secret in doc.secret_blocks() {
                let effective = Audience::narrow(Some(&secret.audience), &map_effective);
                secret_blocks.push(SecretBlockView {
                    id: secret.id,
                    slot: None,
                    effective_audience: effective.clone(),
                });
                if effective != Audience::AllPlayers && effective != map_effective {
                    let text = extract_text_units(&Doc {
                        blocks: secret.content.clone(),
                    });
                    still_hidden.push(MapHiddenView {
                        kind: MapHiddenKind::SecretBlock,
                        id: secret.id,
                        label: secret.label.clone(),
                        excerpt: excerpt(&text),
                        audience: secret.audience.clone(),
                        effective_audience: effective,
                    });
                }
            }
        }
        let narrows = |effective: &Audience, container: &Audience| {
            *effective != Audience::AllPlayers && effective != container
        };
        for layer in ctx.layers.iter().filter(|layer| layer.map == map.id) {
            let (_, effective) = &layer_audience[&layer.id];
            if narrows(effective, &map_effective) {
                still_hidden.push(MapHiddenView {
                    kind: MapHiddenKind::Layer,
                    id: layer.id,
                    label: Some(layer.name.clone()),
                    excerpt: None,
                    audience: layer.audience.clone(),
                    effective_audience: effective.clone(),
                });
            }
        }
        for group in ctx.groups.iter().filter(|group| group.map == map.id) {
            let effective = &group_audience[&group.id];
            if narrows(effective, &map_effective) {
                still_hidden.push(MapHiddenView {
                    kind: MapHiddenKind::Group,
                    id: group.id,
                    label: Some(group.name.clone()),
                    excerpt: None,
                    audience: group.audience.clone(),
                    effective_audience: effective.clone(),
                });
            }
        }
        pin_effective.sort_by_key(|(pin, _, _)| pin.id);
        for (pin, container, effective) in &pin_effective {
            if narrows(effective, container) {
                still_hidden.push(MapHiddenView {
                    kind: MapHiddenKind::Pin,
                    id: pin.id,
                    label: Some(pin.label.clone()),
                    excerpt: None,
                    audience: pin.audience.clone(),
                    effective_audience: effective.clone(),
                });
            }
        }
        area_effective.sort_by_key(|(area, _, _)| area.id);
        for (area, container, effective) in &area_effective {
            if narrows(effective, container) {
                still_hidden.push(MapHiddenView {
                    kind: MapHiddenKind::Area,
                    id: area.id,
                    label: Some(area.label.clone()),
                    excerpt: None,
                    audience: area.audience.clone(),
                    effective_audience: effective.clone(),
                });
            }
        }
        MapDmView {
            audience: map.audience.clone(),
            effective_audience: map_effective.clone(),
            universe_audience: universe.audience.clone(),
            depicts_page_id: map.depicts,
            pending_image: pending(ctx.images, None, ctx.progress),
            created_at: map.created_at,
            updated_at: map.updated_at,
            secret_blocks,
            mentions: mention_statuses(map.description.as_ref(), &map_effective, &pages),
            still_hidden,
        }
    });

    Some(Projected::new(MapView {
        id: map.id,
        universe: UniverseLinkView {
            id: universe.id,
            name: universe.name.clone(),
        },
        title: map.title.clone(),
        description,
        base_label: map.base_label.clone(),
        depicts,
        scale: map.scale.clone(),
        default_view: map.default_view.clone(),
        image: current(ctx.images, None).and_then(image_view),
        layers,
        groups,
        pins,
        areas,
        mentions,
        dm,
    }))
}

/// The maps of a universe the viewer can see, by title. `maps` pairs each map with its ready base
/// image; `pages` are the pages they depict, as stored. `None` when the viewer can't see the
/// universe.
pub fn project_maps(
    viewer: &Viewer,
    universe: &UniverseRecord,
    maps: &[(MapRecord, Option<MapImageRecord>)],
    pages: &[MentionCandidate],
) -> Option<Projected<Vec<MapSummaryView>>> {
    if !universe.audience.admits(viewer) {
        return None;
    }
    let pages: HashMap<Uuid, &MentionCandidate> = pages.iter().map(|page| (page.node.id, page)).collect();
    let mut views: Vec<MapSummaryView> = maps
        .iter()
        .filter(|(map, _)| map.universe_id == universe.id)
        .filter(|(map, _)| map_visible(viewer, &universe.audience, &map.audience))
        .map(|(map, image)| MapSummaryView {
            id: map.id,
            title: map.title.clone(),
            depicts: map
                .depicts
                .and_then(|id| pages.get(&id))
                .filter(|page| {
                    page_visible(
                        viewer,
                        &page.universe_audience,
                        &page.node.audience,
                        page.node.deleted,
                    )
                })
                .map(|page| PageLinkView::from_node(&page.node)),
            image: image
                .as_ref()
                .filter(|image| image.map == map.id && image.layer.is_none())
                .and_then(image_view),
            dm: viewer.is_dm().then(|| SlotDmView {
                audience: map.audience.clone(),
                effective_audience: map_audience(&universe.audience, &map.audience),
                pending_image: None,
            }),
        })
        .collect();
    views.sort_by(|a, b| {
        a.title
            .to_lowercase()
            .cmp(&b.title.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    Some(Projected::new(views))
}

/// The visible maps among `maps`, by title (maps depicting a page, maps named in its fields).
pub fn visible_map_links(viewer: &Viewer, maps: &[MapCandidate]) -> Vec<MapLinkView> {
    let mut links: Vec<MapLinkView> = maps
        .iter()
        .filter(|map| map_visible(viewer, &map.universe_audience, &map.audience))
        .map(|map| MapLinkView {
            id: map.id,
            title: map.title.clone(),
        })
        .collect();
    links.sort_by(|a, b| {
        a.title
            .to_lowercase()
            .cmp(&b.title.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    links.dedup_by_key(|link| link.id);
    links
}

/// The visible parts among `candidates` ("On maps"), by map title and part label: part ∩ group ∩
/// floor ∩ map ∩ universe, as on the map itself.
fn placed<'a>(viewer: &Viewer, candidates: &'a [PlacementCandidate]) -> Vec<&'a PlacementCandidate> {
    let mut out: Vec<&PlacementCandidate> = candidates
        .iter()
        .filter(|candidate| {
            let map = map_audience(&candidate.map.universe_audience, &candidate.map.audience);
            pin_audience(
                &map,
                candidate.group.as_ref(),
                candidate.floor.as_ref(),
                &candidate.audience,
            )
            .admits(viewer)
        })
        .collect();
    out.sort_by(|a, b| {
        a.map
            .title
            .to_lowercase()
            .cmp(&b.map.title.to_lowercase())
            .then_with(|| a.map.id.cmp(&b.map.id))
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
            .then_with(|| a.part_id.cmp(&b.part_id))
    });
    out
}

/// The visible pins among `candidates` ("On maps"), by map title and pin label.
pub fn project_placements(viewer: &Viewer, candidates: &[PlacementCandidate]) -> Vec<PinPlacementView> {
    placed(viewer, candidates)
        .into_iter()
        .map(|candidate| PinPlacementView {
            map: MapLinkView {
                id: candidate.map.id,
                title: candidate.map.title.clone(),
            },
            pin_id: candidate.part_id,
            label: candidate.label.clone(),
        })
        .collect()
}

/// The visible areas among `candidates` ("On maps"), by map title and area label.
pub fn project_area_placements(viewer: &Viewer, candidates: &[PlacementCandidate]) -> Vec<AreaPlacementView> {
    placed(viewer, candidates)
        .into_iter()
        .map(|candidate| AreaPlacementView {
            map: MapLinkView {
                id: candidate.map.id,
                title: candidate.map.title.clone(),
            },
            area_id: candidate.part_id,
            label: candidate.label.clone(),
        })
        .collect()
}

/// One map or layer image's metadata for a DM (the upload reply).
pub fn project_pending_image(
    viewer: &Viewer,
    image: &MapImageRecord,
    progress: &HashMap<Uuid, u8>,
) -> Result<Projected<PendingImageView>, NotPermitted> {
    viewer.require_dm()?;
    Ok(Projected::new(PendingImageView {
        id: image.id,
        status: image.status,
        progress: (image.status == ImageStatus::Processing)
            .then(|| progress.get(&image.id).copied().unwrap_or(0)),
        error: image.error.clone(),
        width: image.width,
        height: image.height,
    }))
}

/// The reply to adding a layer, group, pin or area: its id, and the map as the DM now sees it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MapPartCreated {
    pub id: Uuid,
    pub map: MapView,
}

/// Wraps a projected map with the id of the part just added to it.
pub fn created_in(map: Projected<MapView>, id: Uuid) -> Projected<MapPartCreated> {
    let map = map.get().clone();
    Projected::new(MapPartCreated { id, map })
}
