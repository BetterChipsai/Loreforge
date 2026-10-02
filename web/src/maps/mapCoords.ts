/**
 * Base-image pixels ↔ Leaflet coordinates (SPEC §8: "one tested utility module"). Maps use
 * `CRS.Simple`: at zoom `nativeZoom` one image pixel is one screen pixel, and the pixel (x, y)
 * (origin top-left, y down) sits at `LatLng(-y / 2^nativeZoom, x / 2^nativeZoom)`. Every image of
 * a map (the base, its floors and overlays) is stretched to the base image's bounds.
 */

/** The coordinate space of a map: its base image's size and native zoom. */
export interface MapSpace {
  width: number
  height: number
  nativeZoom: number
}

/** A Leaflet `[lat, lng]` pair. */
export type LatLngTuple = [number, number]

/** A Leaflet bounds pair: south-west, north-east. */
export type BoundsTuple = [LatLngTuple, LatLngTuple]

/** The space every image of a map is drawn in: its base image's. */
export function mapSpace(image: { width: number; height: number; nativeZoom: number }): MapSpace {
  return { width: image.width, height: image.height, nativeZoom: image.nativeZoom }
}

function scale(space: MapSpace): number {
  return 2 ** space.nativeZoom
}

export function toLatLng(space: MapSpace, x: number, y: number): LatLngTuple {
  const s = scale(space)
  return [-y / s, x / s]
}

export function toPixel(space: MapSpace, lat: number, lng: number): { x: number; y: number } {
  const s = scale(space)
  return { x: lng * s, y: -lat * s }
}

/** Keeps a point on the image (the server refuses pins outside it). */
export function clampPixel(space: MapSpace, x: number, y: number): { x: number; y: number } {
  return {
    x: Math.min(Math.max(x, 0), space.width),
    y: Math.min(Math.max(y, 0), space.height),
  }
}

/** The image's bounds: from the bottom-left corner to the top-right one. */
export function imageBounds(space: MapSpace): BoundsTuple {
  const s = scale(space)
  return [
    [-space.height / s, 0],
    [0, space.width / s],
  ]
}

/** The Leaflet zoom for a zoom relative to the native size (0: one image pixel per screen pixel). */
export function toLeafletZoom(space: MapSpace, relative: number): number {
  return space.nativeZoom + relative
}

export function toRelativeZoom(space: MapSpace, zoom: number): number {
  return zoom - space.nativeZoom
}

/** A tiled image: its own size and native zoom (tiles exist for zooms 0..nativeZoom). */
export interface TiledImage {
  width: number
  height: number
  nativeZoom: number
}

export interface TileOptions {
  /** How large one 256 px tile of this image is on screen, in map pixels. */
  tileSize: { x: number; y: number }
  /** Added to the map's zoom to get the image's own zoom level for the tile URL. */
  zoomOffset: number
  minNativeZoom: number
  maxNativeZoom: number
  bounds: BoundsTuple
}

/**
 * `TileLayer` options that stretch a tiled image over the base image's bounds. For the base image
 * itself this is the plain pyramid (256 px tiles, no offset). For a layer of another size, one of
 * its tiles covers `256 · base / layer` map pixels, and its zoom level `k` belongs to the map zoom
 * `k - (layer.nativeZoom - base.nativeZoom)`, so the two pyramids line up at every zoom.
 */
export function tileOptions(base: MapSpace, image: TiledImage): TileOptions {
  const zoomOffset = image.nativeZoom - base.nativeZoom
  return {
    tileSize: { x: (256 * base.width) / image.width, y: (256 * base.height) / image.height },
    zoomOffset,
    minNativeZoom: -zoomOffset,
    maxNativeZoom: base.nativeZoom,
    bounds: imageBounds(base),
  }
}

/** The zoom range the viewer allows: out to see the whole map, in a little past native size. */
export function zoomRange(space: MapSpace): { min: number; max: number } {
  return { min: Math.min(-2, space.nativeZoom - 6), max: space.nativeZoom + 2 }
}
