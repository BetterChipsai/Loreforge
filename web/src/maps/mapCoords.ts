import type { AreaShape, MapPoint } from '@/api/maps'

/**
 * Base-image pixels ↔ Leaflet coordinates (SPEC §8: "one tested utility module"). Maps use
 * `CRS.Simple`: at zoom `nativeZoom` one image pixel is one screen pixel, and the pixel (x, y)
 * (origin top-left, y down) sits at `LatLng(-y / 2^nativeZoom, x / 2^nativeZoom)`. Every image of
 * a map (the base, its floors and overlays) is stretched to the base image's bounds. Areas
 * (ADR-134) are drawn from here too, so pins and shapes can never disagree on where a pixel is.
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

/** A box in base-image pixels: its left, top, right and bottom edges. */
export interface PixelBox {
  minX: number
  minY: number
  maxX: number
  maxY: number
}

/** Leaflet writes `-0` for the top edge; bounds compare equal to `imageBounds` without it. */
function unsigned(value: number): number {
  return value === 0 ? 0 : value
}

/** The image's bounds: from the bottom-left corner to the top-right one. */
export function imageBounds(space: MapSpace): BoundsTuple {
  const s = scale(space)
  return [
    [-space.height / s, 0],
    [0, space.width / s],
  ]
}

/** A box's bounds, south-west to north-east like `imageBounds`. */
export function boxToBounds(space: MapSpace, box: PixelBox): BoundsTuple {
  const [south, west] = toLatLng(space, box.minX, box.maxY)
  const [north, east] = toLatLng(space, box.maxX, box.minY)
  return [
    [unsigned(south), unsigned(west)],
    [unsigned(north), unsigned(east)],
  ]
}

export function toLatLngs(space: MapSpace, points: readonly MapPoint[]): LatLngTuple[] {
  return points.map((point) => toLatLng(space, point.x, point.y))
}

/**
 * A circle's radius for `L.Circle`. Under `CRS.Simple` Leaflet measures it in longitude units
 * (`Circle._project` subtracts it from the projected centre), and `toLatLng` divides x by
 * 2^nativeZoom, so the radius is divided the same way: at the native zoom it is `r` screen pixels.
 */
export function toLeafletRadius(space: MapSpace, radius: number): number {
  return radius / scale(space)
}

/**
 * An area's shape as Leaflet draws it: polygons and rectangles as polygons (a rectangle's corners
 * clockwise from the top left), circles as a centre and a radius.
 */
export type LeafletShape =
  { kind: 'polygon'; positions: LatLngTuple[] } | { kind: 'circle'; centre: LatLngTuple; radius: number }

export function leafletShape(space: MapSpace, shape: AreaShape): LeafletShape {
  switch (shape.kind) {
    case 'polygon':
      return { kind: 'polygon', positions: toLatLngs(space, shape.points) }
    case 'rectangle': {
      const { x, y, width, height } = shape
      return {
        kind: 'polygon',
        positions: [
          toLatLng(space, x, y),
          toLatLng(space, x + width, y),
          toLatLng(space, x + width, y + height),
          toLatLng(space, x, y + height),
        ],
      }
    }
    case 'circle':
      return {
        kind: 'circle',
        centre: toLatLng(space, shape.x, shape.y),
        radius: toLeafletRadius(space, shape.radius),
      }
  }
}

/**
 * Where a map opens: a point in base-image pixels and a zoom relative to the native size (a pin,
 * a default view), or a box to fit (an area).
 */
export type MapFocus = { x: number; y: number; zoom?: number } | { box: PixelBox }

/** How the map gets to a focus: centred on a point, fitted to a box, or showing the whole image. */
export type FocusPlan =
  | { kind: 'view'; centre: LatLngTuple; zoom: number }
  | { kind: 'fit'; bounds: BoundsTuple; maxZoom: number }
  | { kind: 'whole' }

/**
 * The view a map opens on: the focus if there is one, else the map's default view, else the whole
 * image. A box is fitted, never zoomed in past the native size, so a small area isn't blown up.
 */
export function focusPlan(
  space: MapSpace,
  focus: MapFocus | null | undefined,
  defaultView: { x: number; y: number; zoom: number } | null | undefined,
): FocusPlan {
  if (focus && 'box' in focus) {
    return { kind: 'fit', bounds: boxToBounds(space, focus.box), maxZoom: toLeafletZoom(space, 0) }
  }
  const view = focus ?? defaultView
  if (!view) return { kind: 'whole' }
  return { kind: 'view', centre: toLatLng(space, view.x, view.y), zoom: toLeafletZoom(space, view.zoom ?? 0) }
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
  /** The map zooms whose tiles exist: the image's levels 0..nativeZoom, less the offset. */
  minNativeZoom: number
  maxNativeZoom: number
  /** The map's own zoom range: the layer shows (scaled) wherever the map can zoom. */
  minZoom: number
  maxZoom: number
  bounds: BoundsTuple
}

/**
 * `TileLayer` options that stretch a tiled image over the base image's bounds.
 *
 * At map zoom `z` the base image is `base.width · 2^(z - base.nativeZoom)` px wide on screen, and
 * the image's level `k` is `image.width · 2^(k - image.nativeZoom)` px wide (tiles.rs
 * `level_size`). The offset picks, for every map zoom, the level closest to the size on screen,
 * so a larger layer doesn't fetch more tiles than the screen shows and a smaller one isn't blurred
 * while a sharper level exists. With an aspect ratio other than the base's (SPEC §8 asks for the
 * same), the axis that needs more detail decides. One tile then covers `256 · base / image ·
 * 2^(image.nativeZoom - base.nativeZoom - offset)` map pixels on each axis, so the two pyramids
 * line up. For the base image itself this is the plain pyramid: 256 px tiles, no offset.
 */
export function tileOptions(base: MapSpace, image: TiledImage): TileOptions {
  const levels = image.nativeZoom - base.nativeZoom
  const detail = Math.min(image.width / base.width, image.height / base.height)
  const zoomOffset = Math.round(levels - Math.log2(detail))
  const scale = 2 ** (levels - zoomOffset)
  const range = zoomRange(base)
  return {
    tileSize: {
      x: ((256 * base.width) / image.width) * scale,
      y: ((256 * base.height) / image.height) * scale,
    },
    zoomOffset,
    minNativeZoom: -zoomOffset,
    maxNativeZoom: image.nativeZoom - zoomOffset,
    minZoom: range.min,
    maxZoom: range.max,
    bounds: imageBounds(base),
  }
}

/**
 * The zoom range the viewer allows: out to see the whole map, in a little past native size. Below
 * zoom 0 tiled images show their level 0 scaled down (Leaflet's tile layers stop at 0 otherwise).
 */
export function zoomRange(space: MapSpace): { min: number; max: number } {
  return { min: Math.min(-2, space.nativeZoom - 6), max: space.nativeZoom + 2 }
}
