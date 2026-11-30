import L, { type LeafletEvent, type LeafletMouseEvent } from 'leaflet'
import { useLayoutEffect, useMemo, useRef, useState } from 'react'
import { Marker } from 'react-leaflet'

import type { AreaShape, MapPoint } from '@/api/maps'
import {
  type CircleShape,
  edgeMidpoint,
  insertVertex,
  moveRectCorner,
  moveVertex,
  type PolygonShape,
  radiusHandle,
  rectangleCorners,
  type RectangleShape,
  removeVertex,
  roundShape,
  shapeSignature,
  withRadius,
} from '@/maps/areaGeometry'
import { HANDLE_PANE } from '@/maps/MapCanvas'
import { clampPixel, type LatLngTuple, type MapSpace, toLatLng, toPixel } from '@/maps/mapCoords'

/** A polygon offers a handle in the middle of every edge (to add a corner) up to this many corners. */
export const MAX_MIDPOINT_CORNERS = 200

type HandleKind = 'vertex' | 'midpoint' | 'corner' | 'radius'

/** One handle: what dragging it does, keyed so a drag keeps its marker (`v3`, `m3`, `c2`, `r`). */
interface Handle {
  key: string
  kind: HandleKind
  at: MapPoint
  /** The shape a drag starts from (a midpoint's has its new corner already). */
  start: (shape: AreaShape) => AreaShape
  /** The shape with the handle dragged to `point` (on the image), from the shape the drag started with. */
  drag: (start: AreaShape, point: MapPoint) => AreaShape
}

const ICONS: Record<HandleKind, L.DivIcon> = {
  vertex: handleIcon('vertex'),
  midpoint: handleIcon('midpoint'),
  corner: handleIcon('corner'),
  radius: handleIcon('radius'),
}

/** A 24 px target (WCAG 2.5.8) with its dot drawn by maps.css. */
function handleIcon(kind: HandleKind): L.DivIcon {
  return L.divIcon({
    className: `lf-handle-icon lf-handle-icon--edit lf-handle-icon--${kind}`,
    iconSize: [24, 24],
    iconAnchor: [12, 12],
  })
}

function handlesOf(shape: AreaShape, space: MapSpace): Handle[] {
  switch (shape.kind) {
    case 'polygon': {
      const vertices = shape.points.map<Handle>((point, index) => ({
        key: `v${index}`,
        kind: 'vertex',
        at: point,
        start: (current) => current,
        drag: (start, to) => moveVertex(start as PolygonShape, index, to, space),
      }))
      if (shape.points.length > MAX_MIDPOINT_CORNERS) return vertices
      const midpoints = shape.points.map<Handle>((_, index) => ({
        key: `m${index}`,
        kind: 'midpoint',
        at: edgeMidpoint(shape, index),
        // The new corner goes after corner `index`, where the drag then moves it.
        start: (current) =>
          insertVertex(
            current as PolygonShape,
            index + 1,
            edgeMidpoint(current as PolygonShape, index),
            space,
          ) ?? current,
        drag: (start, to) => moveVertex(start as PolygonShape, index + 1, to, space),
      }))
      return [...vertices, ...midpoints]
    }
    case 'rectangle':
      return rectangleCorners(shape).map<Handle>((point, corner) => ({
        key: `c${corner}`,
        kind: 'corner',
        at: point,
        start: (current) => current,
        drag: (start, to) => moveRectCorner(start as RectangleShape, corner, to, space),
      }))
    case 'circle':
      return [
        {
          key: 'r',
          kind: 'radius',
          at: radiusHandle(shape),
          start: (current) => current,
          drag: (start, to) => {
            const circle = start as CircleShape
            return withRadius(circle, Math.hypot(to.x - circle.x, to.y - circle.y), space)
          },
        },
      ]
  }
}

export interface AreaHandlesProps {
  /** The shape as shown (a stored one already pulled onto the image). */
  shape: AreaShape
  space: MapSpace
  /** The shape while a handle is dragged; `null` when the drag changed nothing after all. */
  onDraft: (shape: AreaShape | null) => void
  /** The shape once a drag ends (or a corner is removed), in whole pixels. */
  onCommit: (shape: AreaShape) => void
}

type Handlers = Record<string, (event: LeafletEvent) => void>

interface Drag {
  key: string
  kind: HandleKind
  /** Where its marker was when the drag began: kept as its position, so React never moves it meanwhile. */
  position: LatLngTuple
  /** Its event handlers, kept too, so its listeners stay while the shape changes under it. */
  handlers: Handlers
  /** The shape before the drag, the one it started with (with a midpoint's new corner), the latest. */
  before: AreaShape
  from: AreaShape
  latest: AreaShape
}

/**
 * The open area's edit handles in the editor (ADR-135), above the pins (`lfHandles`): a polygon's
 * corners, and the middles of its edges up to 200 corners (dragging one adds a corner there); a
 * rectangle's four corners; a circle's radius, on its edge. A double click on a corner removes it
 * while more than three are left. During a drag only the dragged handle shows, and React leaves
 * its marker where Leaflet puts it. The handles are for the pointer only: the side panel's shape
 * fields are the keyboard's way (`ShapeField`).
 */
export function AreaHandles({ shape, space, onDraft, onCommit }: AreaHandlesProps) {
  const [dragging, setDragging] = useState<Drag | null>(null)
  const drag = useRef<Drag | null>(null)
  const latest = useRef({ shape, space, onDraft, onCommit })
  useLayoutEffect(() => {
    latest.current = { shape, space, onDraft, onCommit }
  })

  // Keyed on the shape's signature, not its object: positions keep their identity while the
  // shape does, so react-leaflet moves no marker, and get new ones once it changes.
  const signature = shapeSignature(shape)
  const handles = useMemo(() => {
    const pointOf = (event: LeafletEvent) => {
      const { lat, lng } = (event as LeafletMouseEvent).latlng
      const point = toPixel(space, lat, lng)
      return clampPixel(space, point.x, point.y)
    }
    return handlesOf(shape, space).map((handle) => {
      const position = toLatLng(space, handle.at.x, handle.at.y)
      const handlers: Handlers = {
        dragstart: () => {
          const before = latest.current.shape
          const from = handle.start(before)
          const begun = { key: handle.key, kind: handle.kind, position, handlers, before, from, latest: from }
          drag.current = begun
          setDragging(begun)
        },
        drag: (event) => {
          const current = drag.current
          if (!current) return
          current.latest = handle.drag(current.from, pointOf(event))
          latest.current.onDraft(current.latest)
        },
        dragend: () => {
          const current = drag.current
          drag.current = null
          setDragging(null)
          if (!current) return
          const { onDraft: draft, onCommit: commit } = latest.current
          const rounded = roundShape(current.latest, space)
          if (shapeSignature(rounded) === shapeSignature(roundShape(current.before, space))) draft(null)
          else commit(rounded)
        },
        // Listened to, so the click stops at the handle (markers don't pass them on): without it,
        // the map would take a click on a handle, or the first of a double click, as a new pin.
        click: () => undefined,
        dblclick: () => {
          const current = latest.current.shape
          if (handle.kind !== 'vertex' || current.kind !== 'polygon') return
          const removed = removeVertex(current, Number(handle.key.slice(1)))
          if (removed) latest.current.onCommit(roundShape(removed, space))
        },
      }
      return { key: handle.key, kind: handle.kind, position, handlers }
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps -- keyed on the signature on purpose
  }, [signature, space])

  const shown = dragging ? [dragging] : handles
  return (
    <>
      {shown.map((handle) => (
        <Marker
          key={handle.key}
          position={handle.position}
          icon={ICONS[handle.kind]}
          pane={HANDLE_PANE}
          draggable
          keyboard={false}
          eventHandlers={handle.handlers}
        />
      ))}
    </>
  )
}
