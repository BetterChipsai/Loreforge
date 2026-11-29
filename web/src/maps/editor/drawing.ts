import { useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react'

import type { AreaShape, MapPoint } from '@/api/maps'
import {
  clampShape,
  MAX_AREA_POINTS,
  MIN_AREA_POINTS,
  maxRadius,
  parseAreaShape,
  roundShape,
} from '@/maps/areaGeometry'
import { clampPixel, type MapSpace } from '@/maps/mapCoords'

import { useUnsaved } from './unsaved'

/**
 * Drawing a new area in the map editor (ADR-135). `step` is a pure reducer over the draft, so
 * every way of drawing (clicks on the map, the buttons of the drawing bar, keys on the map) goes
 * through the same rules and is tested alone. There is no drag-to-draw: panning between clicks
 * keeps working, and so does touch.
 * - Polygon: each click sets a corner. It is finished by a click on the first corner, by a double
 *   click (its first click already set the last corner), by Enter or by "Finish shape".
 * - Rectangle: one corner, then the opposite one.
 * - Circle: the centre, then a point on the edge.
 * Points are pulled onto the image and rounded to whole pixels as they are set, and a finished
 * shape passes the server's rule (`parseAreaShape`) before it is sent.
 */

export type ShapeTool = 'polygon' | 'rectangle' | 'circle'
export type Tool = 'pin' | ShapeTool

/** The tools in the order the editor offers them. */
export const TOOLS: readonly Tool[] = ['pin', 'polygon', 'rectangle', 'circle']

/** A shape being drawn: the points set so far, in base-image pixels. */
export interface Draft {
  tool: ShapeTool
  points: MapPoint[]
}

export type DrawEvent =
  /** A click on the map (or a point placed at the centre); `detail` counts the clicks in a row. */
  | { type: 'click'; point: MapPoint; detail: number }
  /** A click on the first corner's handle. */
  | { type: 'closeOnFirst' }
  /** Enter, or "Finish shape". */
  | { type: 'finish' }
  /** Backspace, or "Remove last point". */
  | { type: 'undo' }
  /** Esc, "Cancel shape", another floor. */
  | { type: 'cancel' }

/**
 * Why a step changed nothing: a polygon already has the most corners it may have, or its corners
 * all lie on one line (it would have no area), or a corner is already where the point would go; a
 * rectangle's or circle's second point would give it no size (level with the first corner, or on
 * the centre). Said, since from the keyboard (the map moved by the arrow keys, straight across, or
 * not at all) that happens easily.
 */
export type Refusal = 'tooMany' | 'degenerate' | 'same' | 'flat'

export interface StepResult {
  draft: Draft
  /**
   * A finished shape, as the server will take it. The draft that made it stays as it is (it is
   * cleared once the area is created), so a refused write loses nothing.
   */
  shape?: AreaShape
  refused?: Refusal
}

export function emptyDraft(tool: ShapeTool): Draft {
  return { tool, points: [] }
}

/** A point set on the map: on the image, in whole pixels (rounding stays on it: sizes are whole). */
function snap(point: MapPoint, space: MapSpace): MapPoint {
  const clamped = clampPixel(space, point.x, point.y)
  return { x: Math.round(clamped.x), y: Math.round(clamped.y) }
}

function samePoint(a: MapPoint | undefined, b: MapPoint): boolean {
  return a !== undefined && a.x === b.x && a.y === b.y
}

function rectangleFrom(a: MapPoint, b: MapPoint): AreaShape {
  return {
    kind: 'rectangle',
    x: Math.min(a.x, b.x),
    y: Math.min(a.y, b.y),
    width: Math.abs(b.x - a.x),
    height: Math.abs(b.y - a.y),
  }
}

/** A circle around `centre` through `edge`, no larger than fits on the image. */
function circleFrom(centre: MapPoint, edge: MapPoint, space: MapSpace): AreaShape {
  const radius = Math.min(Math.hypot(edge.x - centre.x, edge.y - centre.y), maxRadius(centre, space))
  return { kind: 'circle', x: centre.x, y: centre.y, radius }
}

/** The shape as the editor sends it: clamped, rounded, and passing the server's rule (or `null`). */
function accepted(shape: AreaShape, space: MapSpace): AreaShape | null {
  return parseAreaShape(roundShape(clampShape(shape, space), space), space)
}

/** The shape of a draft whose points are all set: a polygon's corners, or both points of the others. */
function shapeOf(draft: Draft, space: MapSpace): AreaShape | null {
  const [first, second] = draft.points
  switch (draft.tool) {
    case 'polygon':
      return draft.points.length >= MIN_AREA_POINTS ? { kind: 'polygon', points: draft.points } : null
    case 'rectangle':
      return first && second ? rectangleFrom(first, second) : null
    case 'circle':
      return first && second ? circleFrom(first, second, space) : null
  }
}

function finishPolygon(draft: Draft, space: MapSpace): StepResult {
  const raw = shapeOf(draft, space)
  if (!raw) return { draft }
  const shape = accepted(raw, space)
  return shape ? { draft, shape } : { draft, refused: 'degenerate' }
}

function clickPolygon(draft: Draft, point: MapPoint, detail: number, space: MapSpace): StepResult {
  // A triple click is no gesture of its own; its first two clicks did their work.
  if (detail > 2) return { draft }
  // The second click of a double click: the first one already set this corner.
  if (detail === 2) return finishPolygon(draft, space)
  const snapped = snap(point, space)
  if (samePoint(draft.points.at(-1), snapped)) return { draft, refused: 'same' }
  // Back on the first corner (the centre cross can land there too): that closes the polygon, once
  // it has the corners to be one.
  if (samePoint(draft.points[0], snapped)) {
    return canClose(draft) ? finishPolygon(draft, space) : { draft, refused: 'same' }
  }
  if (draft.points.length >= MAX_AREA_POINTS) return { draft, refused: 'tooMany' }
  return { draft: { ...draft, points: [...draft.points, snapped] } }
}

/**
 * A rectangle's or a circle's click: the first point, then the second, which finishes it. A
 * second click giving it no size (level with the first corner or straight above or below it, on
 * the centre, or with the centre on the image's edge) is refused. Once both are set (the area
 * wasn't created), a click sets the second point again. The second click of a double click is
 * ignored: only a single click places a point here.
 */
function clickTwoPoint(draft: Draft, point: MapPoint, detail: number, space: MapSpace): StepResult {
  if (detail > 1) return { draft }
  const snapped = snap(point, space)
  const [first] = draft.points
  if (!first) return { draft: { ...draft, points: [snapped] } }
  const next = { ...draft, points: [first, snapped] }
  const raw = shapeOf(next, space)
  const shape = raw ? accepted(raw, space) : null
  return shape ? { draft: next, shape } : { draft, refused: 'flat' }
}

/**
 * One step of drawing: the draft after `event`, a finished shape if there is one, or why nothing
 * changed. Never changes `draft` itself.
 */
export function step(draft: Draft, event: DrawEvent, space: MapSpace): StepResult {
  switch (event.type) {
    case 'click':
      return draft.tool === 'polygon'
        ? clickPolygon(draft, event.point, event.detail, space)
        : clickTwoPoint(draft, event.point, event.detail, space)
    case 'closeOnFirst':
      return draft.tool === 'polygon' ? finishPolygon(draft, space) : { draft }
    case 'finish': {
      if (draft.tool === 'polygon') return finishPolygon(draft, space)
      const raw = shapeOf(draft, space)
      const shape = raw ? accepted(raw, space) : null
      return shape ? { draft, shape } : { draft }
    }
    case 'undo':
      return draft.points.length === 0
        ? { draft }
        : { draft: { ...draft, points: draft.points.slice(0, -1) } }
    case 'cancel':
      return draft.points.length === 0 ? { draft } : { draft: emptyDraft(draft.tool) }
  }
}

/** Whether the draft can be finished now (Enter, "Finish shape"). */
export function canFinish(draft: Draft): boolean {
  return draft.tool === 'polygon' ? draft.points.length >= MIN_AREA_POINTS : draft.points.length === 2
}

/** Whether a polygon's first corner closes it when clicked. */
export function canClose(draft: Draft): boolean {
  return draft.tool === 'polygon' && draft.points.length >= MIN_AREA_POINTS
}

/**
 * What the map shows of a draft while the pointer is at `cursor` (`null`: off the map): the shape
 * as it would be with the cursor as its next point, or, for a polygon's first edge, a line.
 */
export function preview(
  draft: Draft,
  cursor: MapPoint | null,
  space: MapSpace,
): { shape?: AreaShape; edges?: MapPoint[] } {
  const next = cursor ? snap(cursor, space) : null
  const [first, second] = draft.points
  if (!first) return {}
  switch (draft.tool) {
    case 'polygon': {
      const points = next && !samePoint(draft.points.at(-1), next) ? [...draft.points, next] : draft.points
      if (points.length >= MIN_AREA_POINTS) return { shape: { kind: 'polygon', points } }
      return points.length === 2 ? { edges: points } : {}
    }
    case 'rectangle': {
      const end = second ?? next
      return end ? { shape: rectangleFrom(first, end) } : {}
    }
    case 'circle': {
      const edge = second ?? next
      return edge ? { shape: circleFrom(first, edge, space) } : {}
    }
  }
}

/** The `mapEditor` keys of what the drawing bar says to do next. */
export type InstructionKey =
  | 'drawing.polygonStart'
  | 'drawing.polygonNext'
  | 'drawing.polygonReady'
  | 'drawing.rectangleStart'
  | 'drawing.rectangleEnd'
  | 'drawing.circleStart'
  | 'drawing.circleEnd'

/** What the drawing bar says to do next: a `mapEditor` key and its values. */
export function instructions(draft: Draft): { key: InstructionKey; values?: Record<string, number> } {
  const count = draft.points.length
  switch (draft.tool) {
    case 'polygon':
      if (count === 0) return { key: 'drawing.polygonStart' }
      if (count < MIN_AREA_POINTS) return { key: 'drawing.polygonNext', values: { count } }
      return { key: 'drawing.polygonReady', values: { corners: count } }
    case 'rectangle':
      return { key: count === 0 ? 'drawing.rectangleStart' : 'drawing.rectangleEnd' }
    case 'circle':
      return { key: count === 0 ? 'drawing.circleStart' : 'drawing.circleEnd' }
  }
}

/** The `mapEditor` key of what a refusal says (with `max`, the most corners a polygon has). */
export function refusalKey(
  refusal: Refusal,
  tool: ShapeTool,
):
  | 'drawing.tooMany'
  | 'drawing.degenerate'
  | 'drawing.samePoint'
  | 'drawing.flatRectangle'
  | 'drawing.flatCircle' {
  switch (refusal) {
    case 'tooMany':
      return 'drawing.tooMany'
    case 'degenerate':
      return 'drawing.degenerate'
    case 'same':
      return 'drawing.samePoint'
    case 'flat':
      return tool === 'circle' ? 'drawing.flatCircle' : 'drawing.flatRectangle'
  }
}

/** The tool chosen and what is drawn with it, as the editor holds them. */
export interface Drawing {
  tool: Tool
  /** The shape being drawn; `null` with the pin tool. */
  draft: Draft | null
  /** A finished shape is being created; the draft waits for the answer. */
  busy: boolean
  /** Why the last step changed nothing, until the next one. */
  refusal: Refusal | null
  /** How many steps were refused so far: the same refusal twice is said twice. */
  refusals: number
  /** Chooses a tool, dropping what was drawn. */
  choose: (tool: Tool) => void
  /** Back to the pin tool, unless a shape has points set: those are kept, with their tool. */
  toPin: () => void
  dispatch: (event: DrawEvent) => void
}

interface DrawingState {
  draft: Draft | null
  busy: boolean
  refusal: Refusal | null
  refusals: number
}

const IDLE = { draft: null, busy: false, refusal: null } as const

/**
 * The editor's tool and draft. A finished shape goes to `onShape`, which creates the area and
 * answers whether it did: only then is the draft dropped and the pin tool chosen again (with a
 * shape tool still chosen, the new area's handles would be out of reach), also when the draft was
 * dropped meanwhile (another floor) or another tool chosen, unless a new shape has points by then.
 * A refused create keeps the draft, so the DM can try again. Meanwhile the draft takes no other
 * points; only another floor drops it (the area is created all the same, so the drawing bar and Esc
 * don't offer that). A draft with points counts as unsaved: leaving the editor asks first.
 */
export function useDrawing({
  space,
  onShape,
}: {
  /** The map's space; `null` while it has no image (nothing can be drawn). */
  space: MapSpace | null
  onShape: (shape: AreaShape) => Promise<boolean>
}): Drawing {
  const [state, setState] = useState<DrawingState>({ ...IDLE, refusals: 0 })
  // The state as of now (events can come faster than renders), and the work under way.
  const current = useRef(state)
  const settled = useRef<Promise<unknown>>(Promise.resolve())
  const latest = useRef({ space, onShape })
  useLayoutEffect(() => {
    latest.current = { space, onShape }
  })
  const commit = useCallback((next: DrawingState) => {
    current.current = next
    setState(next)
  }, [])

  const choose = useCallback(
    (tool: Tool) =>
      commit({
        ...current.current,
        draft: tool === 'pin' ? null : emptyDraft(tool),
        busy: false,
        refusal: null,
      }),
    [commit],
  )
  const toPin = useCallback(() => {
    const { draft } = current.current
    if (draft && draft.points.length === 0) choose('pin')
  }, [choose])

  const dispatch = useCallback(
    (event: DrawEvent) => {
      const { draft, busy } = current.current
      const area = latest.current.space
      if (!draft || !area || (busy && event.type !== 'cancel')) return
      const result = step(draft, event, area)
      const { refusals } = current.current
      if (result.refused) {
        commit({ ...current.current, refusal: result.refused, refusals: refusals + 1 })
        return
      }
      commit({ draft: result.draft, busy: result.shape !== undefined, refusal: null, refusals })
      if (!result.shape) return
      const made = result.draft
      const done = (created: boolean) => {
        const now = current.current
        if (now.draft === made) {
          commit({ ...now, ...(created ? IDLE : { draft: made, busy: false, refusal: null }) })
        } else if (created && (now.draft?.points.length ?? 0) === 0) {
          // Dropped, or another tool chosen, meanwhile: the area is there all the same, edited
          // with the pin tool. A new shape with points stays.
          commit({ ...now, ...IDLE })
        }
      }
      settled.current = latest.current.onShape(result.shape).then(done, () => done(false))
    },
    [commit],
  )

  useUnsaved({
    unsaved: () => (current.current.draft?.points.length ?? 0) > 0,
    // A shape being created is dropped once the answer is in: leaving waits for that.
    settled: () => settled.current,
  })

  const tool = state.draft?.tool ?? 'pin'
  return useMemo(
    () => ({
      tool,
      draft: state.draft,
      busy: state.busy,
      refusal: state.refusal,
      refusals: state.refusals,
      choose,
      toPin,
      dispatch,
    }),
    [tool, state, choose, toPin, dispatch],
  )
}
