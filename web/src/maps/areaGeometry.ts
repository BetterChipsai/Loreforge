import type { AreaShape, MapPoint } from '@/api/maps'

import type { MapSpace, PixelBox } from './mapCoords'

/**
 * Areas' geometry (ADR-134, ADR-135), in base-image pixels with the origin at the top left. Pure:
 * no React, no Leaflet. `parseAreaShape` is the server's rule (`parse_area_shape` in
 * crates/domain/src/maps/input.rs), computed the same way, so the web app refuses exactly what the
 * server would.
 */

/** The fewest and most corners a polygon keeps (the server's `MAX_AREA_POINTS`). */
export const MIN_AREA_POINTS = 3
export const MAX_AREA_POINTS = 500

type Size = Pick<MapSpace, 'width' | 'height'>

/** The smallest box around the shape. */
export function shapeBox(shape: AreaShape): PixelBox {
  switch (shape.kind) {
    case 'polygon':
      return shape.points.reduce<PixelBox>(
        (box, point) => ({
          minX: Math.min(box.minX, point.x),
          minY: Math.min(box.minY, point.y),
          maxX: Math.max(box.maxX, point.x),
          maxY: Math.max(box.maxY, point.y),
        }),
        { minX: Infinity, minY: Infinity, maxX: -Infinity, maxY: -Infinity },
      )
    case 'rectangle':
      return { minX: shape.x, minY: shape.y, maxX: shape.x + shape.width, maxY: shape.y + shape.height }
    case 'circle':
      return {
        minX: shape.x - shape.radius,
        minY: shape.y - shape.radius,
        maxX: shape.x + shape.radius,
        maxY: shape.y + shape.radius,
      }
  }
}

/** Twice the signed area of a polygon (shoelace): positive when its corners run clockwise on screen. */
function doubleSignedArea(points: readonly MapPoint[]): number {
  let sum = 0
  points.forEach((point, index) => {
    const next = points[(index + 1) % points.length] ?? point
    sum += point.x * next.y - next.x * point.y
  })
  return sum
}

/**
 * How much of the image the shape covers, in square pixels. For a polygon whose edges cross, the
 * signed areas of its loops partly cancel out, so this can be less than what is painted.
 */
export function shapeArea(shape: AreaShape): number {
  switch (shape.kind) {
    case 'polygon':
      return Math.abs(doubleSignedArea(shape.points)) / 2
    case 'rectangle':
      return shape.width * shape.height
    case 'circle':
      return Math.PI * shape.radius ** 2
  }
}

function boxArea(box: PixelBox): number {
  return (box.maxX - box.minX) * (box.maxY - box.minY)
}

/**
 * Areas in the order they are drawn: the largest first, so a town drawn inside a kingdom lies on
 * top of it and stays clickable. Measured by the bounding box, which a shape inside another can
 * never exceed (unlike a self-crossing polygon's area, whose loops can cancel out); then by area,
 * for shapes with the same box (a circle in its square); then by id, so the order never depends
 * on the input's.
 */
export function drawOrder<T extends { id: string; shape: AreaShape }>(areas: readonly T[]): T[] {
  return areas
    .map((area) => ({ area, box: boxArea(shapeBox(area.shape)), size: shapeArea(area.shape) }))
    .sort(
      (a, b) =>
        b.box - a.box || b.size - a.size || (a.area.id < b.area.id ? -1 : a.area.id > b.area.id ? 1 : 0),
    )
    .map((entry) => entry.area)
}

/**
 * The `stack` key of areas drawn together (`MapArea`): their ids and kinds of shape, in drawing
 * order. A change of kind builds a new path, added last, so it changes the key as much as an area
 * coming or going does.
 */
export function stackKey(areas: readonly { id: string; shape: AreaShape }[]): string {
  return areas.map((area) => `${area.id}:${area.shape.kind}`).join(' ')
}

/**
 * Whether an edge from `a` to `b` crosses the horizontal line at `y`. Half-open (one end above,
 * the other on or below), so a corner on the line counts once, not twice.
 */
function crosses(a: MapPoint, b: MapPoint, y: number): boolean {
  return a.y > y !== b.y > y
}

function crossingX(a: MapPoint, b: MapPoint, y: number): number {
  return a.x + ((y - a.y) * (b.x - a.x)) / (b.y - a.y)
}

/** Whether `p` lies inside the polygon, by the even-odd rule Leaflet draws with (`fill-rule`). */
export function pointInPolygon(points: readonly MapPoint[], p: MapPoint): boolean {
  let inside = false
  points.forEach((a, index) => {
    const b = points[(index + 1) % points.length] ?? a
    if (crosses(a, b, p.y) && p.x < crossingX(a, b, p.y)) inside = !inside
  })
  return inside
}

function boxCentre(box: PixelBox): MapPoint {
  return { x: (box.minX + box.maxX) / 2, y: (box.minY + box.maxY) / 2 }
}

/**
 * Where an area's label sits. Rectangles and circles: their centre. Polygons: the centroid when it
 * lies inside (most shapes); otherwise (a crescent, a U) the middle of the widest stretch of the
 * horizontal line through the centroid that lies inside. A polygon with no area falls back to the
 * middle of its box. Linear in the number of corners and deterministic.
 */
export function labelPoint(shape: AreaShape): MapPoint {
  if (shape.kind !== 'polygon') return boxCentre(shapeBox(shape))
  const points = shape.points
  const twice = doubleSignedArea(points)
  if (twice === 0) return boxCentre(shapeBox(shape))
  let cx = 0
  let cy = 0
  points.forEach((point, index) => {
    const next = points[(index + 1) % points.length] ?? point
    const cross = point.x * next.y - next.x * point.y
    cx += (point.x + next.x) * cross
    cy += (point.y + next.y) * cross
  })
  const centroid = { x: cx / (3 * twice), y: cy / (3 * twice) }
  if (pointInPolygon(points, centroid)) return centroid

  const xs: number[] = []
  points.forEach((a, index) => {
    const b = points[(index + 1) % points.length] ?? a
    if (crosses(a, b, centroid.y)) xs.push(crossingX(a, b, centroid.y))
  })
  xs.sort((a, b) => a - b)
  let best: { from: number; to: number } | null = null
  for (let index = 0; index + 1 < xs.length; index += 2) {
    const from = xs[index] ?? 0
    const to = xs[index + 1] ?? from
    if (!best || to - from > best.to - best.from) best = { from, to }
  }
  return best ? { x: (best.from + best.to) / 2, y: centroid.y } : boxCentre(shapeBox(shape))
}

function clamp(value: number, low: number, high: number): number {
  return Math.min(Math.max(value, low), high)
}

/** The largest radius a circle centred at `centre` can have and stay on the image. */
export function maxRadius(centre: MapPoint, space: Size): number {
  return Math.max(0, Math.min(centre.x, centre.y, space.width - centre.x, space.height - centre.y))
}

/**
 * The shape pulled onto the image: corners and centres clamped to it, a rectangle cut to the part
 * on the image, a circle's radius limited so it fits (the server's rescale does the same). Run on
 * a stored shape before editing it, since an old one may lie partly off a new image.
 */
export function clampShape(shape: AreaShape, space: Size): AreaShape {
  switch (shape.kind) {
    case 'polygon':
      return {
        kind: 'polygon',
        points: shape.points.map((point) => ({
          x: clamp(point.x, 0, space.width),
          y: clamp(point.y, 0, space.height),
        })),
      }
    case 'rectangle': {
      const left = clamp(shape.x, 0, space.width)
      const top = clamp(shape.y, 0, space.height)
      const right = clamp(shape.x + shape.width, 0, space.width)
      const bottom = clamp(shape.y + shape.height, 0, space.height)
      return { kind: 'rectangle', x: left, y: top, width: right - left, height: bottom - top }
    }
    case 'circle': {
      const centre = { x: clamp(shape.x, 0, space.width), y: clamp(shape.y, 0, space.height) }
      return { kind: 'circle', ...centre, radius: Math.min(shape.radius, maxRadius(centre, space)) }
    }
  }
}

/**
 * The shape moved by (dx, dy), with the move cut short so the whole shape stays on the image. A
 * shape that already sticks out over one edge is moved back onto the image.
 */
export function translateShape(shape: AreaShape, dx: number, dy: number, space: Size): AreaShape {
  const box = shapeBox(shape)
  const limit = (delta: number, low: number, high: number) => (low > high ? 0 : clamp(delta, low, high))
  const mx = limit(dx, -box.minX, space.width - box.maxX)
  const my = limit(dy, -box.minY, space.height - box.maxY)
  switch (shape.kind) {
    case 'polygon':
      return { kind: 'polygon', points: shape.points.map((point) => ({ x: point.x + mx, y: point.y + my })) }
    case 'rectangle':
      return { ...shape, x: shape.x + mx, y: shape.y + my }
    case 'circle':
      return { ...shape, x: shape.x + mx, y: shape.y + my }
  }
}

/** A polygon, rectangle or circle, by kind. */
export type PolygonShape = Extract<AreaShape, { kind: 'polygon' }>
export type RectangleShape = Extract<AreaShape, { kind: 'rectangle' }>
export type CircleShape = Extract<AreaShape, { kind: 'circle' }>

function onTheImage(point: MapPoint, space: Size): MapPoint {
  return { x: clamp(point.x, 0, space.width), y: clamp(point.y, 0, space.height) }
}

/** The polygon with its corner `index` moved to `point`, kept on the image. */
export function moveVertex(shape: PolygonShape, index: number, point: MapPoint, space: Size): PolygonShape {
  const moved = onTheImage(point, space)
  return { kind: 'polygon', points: shape.points.map((corner, at) => (at === index ? moved : corner)) }
}

/** The middle of the edge from corner `index` to the next one (the last edge closes the polygon). */
export function edgeMidpoint(shape: PolygonShape, index: number): MapPoint {
  const a = shape.points[index] ?? { x: 0, y: 0 }
  const b = shape.points[(index + 1) % shape.points.length] ?? a
  return { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }
}

/**
 * The polygon with a new corner at `point` before corner `index` (at the end for `index` equal to
 * the number of corners), kept on the image; `null` once it has the most corners it may have.
 */
export function insertVertex(
  shape: PolygonShape,
  index: number,
  point: MapPoint,
  space: Size,
): PolygonShape | null {
  if (shape.points.length >= MAX_AREA_POINTS) return null
  const points = [...shape.points]
  points.splice(index, 0, onTheImage(point, space))
  return { kind: 'polygon', points }
}

/** The polygon without corner `index`; `null` when it has only the fewest corners it may have. */
export function removeVertex(shape: PolygonShape, index: number): PolygonShape | null {
  if (shape.points.length <= MIN_AREA_POINTS) return null
  return { kind: 'polygon', points: shape.points.filter((_, at) => at !== index) }
}

/** A rectangle's corners, clockwise from the top left: the order its handles go in. */
export function rectangleCorners(shape: RectangleShape): MapPoint[] {
  const { x, y, width, height } = shape
  return [
    { x, y },
    { x: x + width, y },
    { x: x + width, y: y + height },
    { x, y: y + height },
  ]
}

/**
 * The rectangle with its corner `corner` (0–3, clockwise from the top left) dragged to `point`,
 * the opposite corner staying where it is. Dragged past that corner, the rectangle turns over
 * rather than getting a negative size.
 */
export function moveRectCorner(
  shape: RectangleShape,
  corner: number,
  point: MapPoint,
  space: Size,
): RectangleShape {
  const fixed = rectangleCorners(shape)[(corner + 2) % 4] ?? { x: shape.x, y: shape.y }
  const moved = onTheImage(point, space)
  return {
    kind: 'rectangle',
    x: Math.min(fixed.x, moved.x),
    y: Math.min(fixed.y, moved.y),
    width: Math.abs(moved.x - fixed.x),
    height: Math.abs(moved.y - fixed.y),
  }
}

/** The circle with a new radius, no larger than fits on the image around its centre. */
export function withRadius(shape: CircleShape, radius: number, space: Size): CircleShape {
  return { ...shape, radius: clamp(radius, 0, maxRadius(shape, space)) }
}

/** Where a circle's radius handle sits: on its edge, to the right of its centre. */
export function radiusHandle(shape: CircleShape): MapPoint {
  return { x: shape.x + shape.radius, y: shape.y }
}

function samePoint(a: MapPoint | undefined, b: MapPoint | undefined): boolean {
  return a !== undefined && b !== undefined && a.x === b.x && a.y === b.y
}

/** Corners without repeats in a row or a closing copy of the first (the server drops them too). */
function withoutRepeats(points: readonly MapPoint[]): MapPoint[] {
  const kept: MapPoint[] = []
  for (const point of points) if (!samePoint(kept.at(-1), point)) kept.push(point)
  if (kept.length > 1 && samePoint(kept[0], kept.at(-1))) kept.pop()
  return kept
}

/**
 * The shape in whole pixels, as the editor sends it. A rectangle rounds its edges (so it never
 * grows past the image), a circle's radius is limited again after its centre moved, and a
 * polygon drops the repeats rounding made. Clamp first: on the image, rounding stays on it.
 */
export function roundShape(shape: AreaShape, space: Size): AreaShape {
  switch (shape.kind) {
    case 'polygon':
      return {
        kind: 'polygon',
        points: withoutRepeats(
          shape.points.map((point) => ({ x: Math.round(point.x), y: Math.round(point.y) })),
        ),
      }
    case 'rectangle': {
      const left = Math.round(shape.x)
      const top = Math.round(shape.y)
      return {
        kind: 'rectangle',
        x: left,
        y: top,
        width: Math.round(shape.x + shape.width) - left,
        height: Math.round(shape.y + shape.height) - top,
      }
    }
    case 'circle': {
      const centre = { x: Math.round(shape.x), y: Math.round(shape.y) }
      return {
        kind: 'circle',
        ...centre,
        radius: Math.min(Math.round(shape.radius), maxRadius(centre, space)),
      }
    }
  }
}

/** A stable text for the shape: equal shapes give equal signatures (memo keys, pending writes). */
export function shapeSignature(shape: AreaShape): string {
  switch (shape.kind) {
    case 'polygon':
      return `polygon:${shape.points.map((point) => `${point.x},${point.y}`).join(';')}`
    case 'rectangle':
      return `rectangle:${shape.x},${shape.y},${shape.width},${shape.height}`
    case 'circle':
      return `circle:${shape.x},${shape.y},${shape.radius}`
  }
}

function onImage(x: number, y: number, space: Size): boolean {
  return Number.isFinite(x) && Number.isFinite(y) && x >= 0 && x <= space.width && y >= 0 && y <= space.height
}

/** Whether the points' box is at least 1 px wide and 1 px high. */
function spansAPixel(points: readonly MapPoint[]): boolean {
  const box = shapeBox({ kind: 'polygon', points: [...points] })
  return box.maxX - box.minX >= 1 && box.maxY - box.minY >= 1
}

/**
 * Whether every point lies on the line through the first two: the server's exact cross product,
 * `(b.x − a.x)·(p.y − a.y) − (b.y − a.y)·(p.x − a.x) == 0`, in the same order and without tolerance.
 */
function onOneLine(points: readonly MapPoint[]): boolean {
  const [a, b, ...rest] = points
  if (!a || !b) return true
  return rest.every((p) => (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x) === 0)
}

/**
 * The server's shape rule (ADR-134): the shape as the server would store it, or `null` where it
 * answers 422 `invalid_shape`.
 * - Every number is finite.
 * - The whole shape lies on the image, edges included, and its box is at least 1 px wide and high
 *   (a rectangle's sides at least 1 px, a circle's radius at least 0.5 px).
 * - A polygon loses repeated points in a row and a closing copy of its first point; then 3–500
 *   corners must remain, not all on one line. It may cross itself.
 */
export function parseAreaShape(shape: AreaShape, space: Size): AreaShape | null {
  switch (shape.kind) {
    case 'polygon': {
      const kept: MapPoint[] = []
      for (const point of shape.points) {
        if (!Number.isFinite(point.x) || !Number.isFinite(point.y)) return null
        if (!samePoint(kept.at(-1), point)) {
          // Even without a closing point, this would be one corner too many.
          if (kept.length > MAX_AREA_POINTS) return null
          kept.push({ x: point.x, y: point.y })
        }
      }
      if (kept.length > 1 && samePoint(kept[0], kept.at(-1))) kept.pop()
      const fits =
        kept.length >= MIN_AREA_POINTS &&
        kept.length <= MAX_AREA_POINTS &&
        kept.every((point) => onImage(point.x, point.y, space)) &&
        spansAPixel(kept) &&
        !onOneLine(kept)
      return fits ? { kind: 'polygon', points: kept } : null
    }
    case 'rectangle': {
      const { x, y, width, height } = shape
      const fits =
        [x, y, width, height].every(Number.isFinite) &&
        width >= 1 &&
        height >= 1 &&
        onImage(x, y, space) &&
        onImage(x + width, y + height, space)
      return fits ? { kind: 'rectangle', x, y, width, height } : null
    }
    case 'circle': {
      const { x, y, radius } = shape
      const fits =
        [x, y, radius].every(Number.isFinite) &&
        radius >= 0.5 &&
        onImage(x - radius, y - radius, space) &&
        onImage(x + radius, y + radius, space)
      return fits ? { kind: 'circle', x, y, radius } : null
    }
  }
}
