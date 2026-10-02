//! Maps (SPEC §8): maps with floors, overlays, pin groups and pins, their visibility and
//! projection, and the layout of the tiles behind large images.
//!
//! Every element has its own audience, narrowed by every container (INV-3):
//! - a map by its universe;
//! - a layer (floor or overlay) and a pin group by the map;
//! - a pin by its group and its floor, if it has them, and by the map.
//!
//! Hidden layers, groups and pins are never sent, and a pin's link shows only while the viewer can
//! see its target (INV-5). Mentions in descriptions render per INV-5 but create no backlinks
//! (ADR-027).

mod input;
mod model;
mod tiles;
mod views;

pub use input::{
    MapInputError, check_position, parse_base_label, parse_name, parse_opacity, parse_pin_label, parse_scale,
    parse_view,
};
pub use model::{
    ImageStatus, LayerKind, LayerRecord, MapCandidate, MapImageRecord, MapRecord, MapScale, MapViewport,
    PinColor, PinGroupRecord, PinIcon, PinLink, PinRecord,
};
pub use tiles::{MapFile, SINGLE_IMAGE_MAX, TILE_SIZE, TileLayout, grant_map_file, native_zoom};
pub use views::{
    LayerView, MapContext, MapDmView, MapHiddenKind, MapHiddenView, MapImageView, MapLinkView,
    MapPartCreated, MapSummaryView, MapView, PendingImageView, PinDmView, PinGroupView, PinPlacementView,
    PinView, PlacementCandidate, SlotDmView, created_in, map_audience, map_visible, pin_audience,
    project_map, project_maps, project_pending_image, project_placements, visible_map_links,
};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::field_reassign_with_default)]
mod tests;
