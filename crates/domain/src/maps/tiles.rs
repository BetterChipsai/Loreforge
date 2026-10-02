//! The files behind a map or layer image (ADR-111), and the one check that decides who may fetch
//! them.
//!
//! Every image gets a thumbnail. An image up to [`SINGLE_IMAGE_MAX`] pixels on its longer side is
//! served whole at its native size; a larger one as a pyramid of [`TILE_SIZE`] px tiles, from zoom
//! 0 (the whole image in about one tile) to its native zoom (one image pixel per tile pixel). Edge
//! tiles are padded to the full size with transparency, so they are PNG; the rest are JPEG unless
//! the image itself has transparency.

use serde::Serialize;

use super::model::{ImageStatus, MapImageRecord};
use crate::assets::{AccessGrant, GrantedFile, ImageFormat};
use crate::audience::Audience;
use crate::viewer::Viewer;

/// The side of a tile, in pixels.
pub const TILE_SIZE: u32 = 256;

/// The longest side served as one image; anything larger is tiled (SPEC §8: "~4096 px").
pub const SINGLE_IMAGE_MAX: u32 = 4096;

/// The zoom at which one image pixel is one screen pixel, when zoom 0 shows the longer side in
/// about one tile: the smallest `z` with `256 · 2^z ≥ max(width, height)`.
pub fn native_zoom(width: u32, height: u32) -> u8 {
    let longest = width.max(height);
    let mut zoom = 0u8;
    while u64::from(TILE_SIZE) << zoom < u64::from(longest) {
        zoom += 1;
    }
    zoom
}

/// The tile pyramid of a large image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct TileLayout {
    pub width: u32,
    pub height: u32,
    /// The native zoom: tiles exist for zooms `0..=max_zoom`.
    pub max_zoom: u8,
}

impl TileLayout {
    /// The pyramid of an image, or `None` when it is small enough to be served whole.
    pub fn for_image(width: u32, height: u32) -> Option<Self> {
        (width.max(height) > SINGLE_IMAGE_MAX && width > 0 && height > 0).then(|| Self {
            width,
            height,
            max_zoom: native_zoom(width, height),
        })
    }

    /// The image's size at `zoom`: halved (rounding up) once per step below the native zoom.
    pub fn level_size(&self, zoom: u8) -> (u32, u32) {
        let shift = u32::from(self.max_zoom.saturating_sub(zoom));
        let scale = 1u64 << shift;
        let down = |value: u32| u32::try_from(u64::from(value).div_ceil(scale)).unwrap_or(u32::MAX);
        (down(self.width), down(self.height))
    }

    /// Columns and rows of tiles at `zoom`.
    pub fn grid(&self, zoom: u8) -> (u32, u32) {
        let (width, height) = self.level_size(zoom);
        (width.div_ceil(TILE_SIZE), height.div_ceil(TILE_SIZE))
    }

    pub fn contains(&self, zoom: u8, x: u32, y: u32) -> bool {
        if zoom > self.max_zoom {
            return false;
        }
        let (columns, rows) = self.grid(zoom);
        x < columns && y < rows
    }

    /// Whether the tile runs past the image's edge (and is padded).
    pub fn is_partial(&self, zoom: u8, x: u32, y: u32) -> bool {
        let (width, height) = self.level_size(zoom);
        let (columns, rows) = self.grid(zoom);
        (x + 1 == columns && width % TILE_SIZE != 0) || (y + 1 == rows && height % TILE_SIZE != 0)
    }

    /// The format of one tile: PNG at the padded edges or when the image has transparency.
    pub fn tile_format(&self, image: ImageFormat, zoom: u8, x: u32, y: u32) -> ImageFormat {
        if image == ImageFormat::Png || self.is_partial(zoom, x, y) {
            ImageFormat::Png
        } else {
            ImageFormat::Jpeg
        }
    }

    /// Every tile, level by level.
    pub fn tiles(&self) -> impl Iterator<Item = (u8, u32, u32)> + '_ {
        (0..=self.max_zoom).flat_map(move |zoom| {
            let (columns, rows) = self.grid(zoom);
            (0..rows).flat_map(move |y| (0..columns).map(move |x| (zoom, x, y)))
        })
    }
}

/// One file of a map or layer image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MapFile {
    /// The thumbnail (≤320 px), for lists.
    Thumb,
    /// The whole image at its native size (images up to [`SINGLE_IMAGE_MAX`] only).
    Image,
    /// One tile of a large image.
    Tile { zoom: u8, x: u32, y: u32 },
}

/// Whether `viewer` may fetch `file` of `image`: the image must be its owner's ready image, the
/// owner (the map, or a layer of it) visible to the viewer, and the file one the image has. DMs
/// pass the visibility check but not the others: a file that doesn't exist is a 404 for them too.
///
/// `layer` is the audience of the layer the image belongs to, `None` for a map's own image.
pub fn grant_map_file(
    viewer: &Viewer,
    image: &MapImageRecord,
    universe: &Audience,
    map: &Audience,
    layer: Option<&Audience>,
    file: MapFile,
) -> Option<AccessGrant> {
    if image.status != ImageStatus::Ready {
        return None;
    }
    let format = image.format?;
    let owner = Audience::narrow(layer, &map.intersect(universe));
    if !owner.admits(viewer) {
        return None;
    }
    let layout = TileLayout::for_image(image.width, image.height);
    let format = match (file, layout) {
        (MapFile::Thumb, _) | (MapFile::Image, None) => format,
        (MapFile::Tile { zoom, x, y }, Some(layout)) if layout.contains(zoom, x, y) => {
            layout.tile_format(format, zoom, x, y)
        }
        _ => return None,
    };
    Some(AccessGrant::new(image.id, format, GrantedFile::Map(file)))
}
