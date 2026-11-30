import L, { type LeafletMouseEvent } from 'leaflet'
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Circle, Marker, Polygon, Polyline, useMap, useMapEvents } from 'react-leaflet'

import type { MapPoint } from '@/api/maps'
import { HANDLE_PANE } from '@/maps/MapCanvas'
import { leafletShape, type MapSpace, toLatLng, toLatLngs, toPixel } from '@/maps/mapCoords'

import { canClose, type Draft, type DrawEvent, preview } from './drawing'

/**
 * The points set so far, as dots above everything (`lfHandles`). Only the first corner of a polygon
 * that can be closed takes clicks: the others let a click through to the map, so a corner can go
 * right next to another. None is focusable; the keyboard draws with the centre cross.
 */
const POINT_ICON = L.divIcon({
  className: 'lf-handle-icon lf-handle-icon--draft',
  iconSize: [24, 24],
  iconAnchor: [12, 12],
})
const CLOSE_ICON = L.divIcon({
  className: 'lf-handle-icon lf-handle-icon--draft lf-handle-icon--first',
  iconSize: [24, 24],
  iconAnchor: [12, 12],
})

function additive(event: MouseEvent): boolean {
  return event.shiftKey || event.ctrlKey || event.metaKey
}

export interface DrawLayerProps {
  draft: Draft
  space: MapSpace
  onDraw: (event: DrawEvent) => void
  /** The ids of what the drawing bar says (what to do next, the keys), which describe the map. */
  describedBy?: string | undefined
}

/**
 * What a shape tool draws on the map (ADR-135): the shape so far, following the pointer, and its
 * points. Clicks anywhere on the map set points, also just past the image's edge (pulled onto it,
 * so a corner can sit on the edge). On the focused map itself, Space places a point at the centre
 * cross, Enter finishes and Backspace removes the last point.
 */
export function DrawLayer({ draft, space, onDraw, describedBy }: DrawLayerProps) {
  const { t } = useTranslation('mapEditor')
  const leaflet = useMap()
  const latest = useRef({ space, onDraw })
  useLayoutEffect(() => {
    latest.current = { space, onDraw }
  })

  // Where the pointer is, at most once per frame.
  const [cursor, setCursor] = useState<MapPoint | null>(null)
  const frame = useRef<number | null>(null)
  const pointer = useRef<MapPoint | null>(null)
  const handlers = useMemo(
    () => ({
      mousemove: (event: LeafletMouseEvent) => {
        pointer.current = toPixel(latest.current.space, event.latlng.lat, event.latlng.lng)
        if (frame.current !== null) return
        frame.current = requestAnimationFrame(() => {
          frame.current = null
          setCursor(pointer.current)
        })
      },
      mouseout: () => {
        if (frame.current !== null) cancelAnimationFrame(frame.current)
        frame.current = null
        pointer.current = null
        setCursor(null)
      },
      click: (event: LeafletMouseEvent) => {
        // Shift, Ctrl and Cmd select; they set no point.
        if (additive(event.originalEvent)) return
        const point = toPixel(latest.current.space, event.latlng.lat, event.latlng.lng)
        latest.current.onDraw({ type: 'click', point, detail: event.originalEvent.detail })
      },
    }),
    [],
  )
  useMapEvents(handlers)
  useEffect(
    () => () => {
      if (frame.current !== null) cancelAnimationFrame(frame.current)
    },
    [],
  )

  useEffect(() => {
    const container = leaflet.getContainer()
    const onKey = (event: KeyboardEvent) => {
      // On the map itself only: the keys of what is focused on it (the zoom buttons, a pin, an
      // area's label) stay theirs.
      if (event.target !== container) return
      if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey) return
      const draw = latest.current.onDraw
      if (event.key === 'Enter') {
        event.preventDefault()
        draw({ type: 'finish' })
      } else if (event.key === 'Backspace') {
        event.preventDefault()
        draw({ type: 'undo' })
      } else if (event.key === ' ') {
        event.preventDefault()
        const centre = leaflet.getCenter()
        draw({ type: 'click', point: toPixel(latest.current.space, centre.lat, centre.lng), detail: 1 })
      }
    }
    container.addEventListener('keydown', onKey)
    return () => container.removeEventListener('keydown', onKey)
  }, [leaflet])

  // The focused map says what to do next and which keys draw (the drawing bar comes after every
  // marker on the map in the tab order).
  useEffect(() => {
    if (!describedBy) return
    const container = leaflet.getContainer()
    container.setAttribute('aria-describedby', describedBy)
    return () => container.removeAttribute('aria-describedby')
  }, [leaflet, describedBy])

  const closeHandlers = useMemo(() => ({ click: () => latest.current.onDraw({ type: 'closeOnFirst' }) }), [])

  const shown = preview(draft, cursor, space)
  const geometry = shown.shape ? leafletShape(space, shown.shape) : null
  const closable = canClose(draft)

  return (
    <>
      {geometry?.kind === 'circle' ? (
        <Circle
          key="circle"
          center={geometry.centre}
          radius={geometry.radius}
          className="lf-area-draft"
          interactive={false}
        />
      ) : geometry ? (
        <Polygon key="polygon" positions={geometry.positions} className="lf-area-draft" interactive={false} />
      ) : null}
      {shown.edges ? (
        <Polyline
          key="edge"
          positions={toLatLngs(space, shown.edges)}
          className="lf-area-draft-edge"
          interactive={false}
        />
      ) : null}
      {draft.points.map((point, index) =>
        index === 0 && closable ? (
          // Its own key: whether a marker takes clicks is set when it is built.
          <Marker
            key="first-closable"
            position={toLatLng(space, point.x, point.y)}
            icon={CLOSE_ICON}
            pane={HANDLE_PANE}
            keyboard={false}
            title={t('drawing.finish')}
            eventHandlers={closeHandlers}
          />
        ) : (
          <Marker
            key={index}
            position={toLatLng(space, point.x, point.y)}
            icon={POINT_ICON}
            pane={HANDLE_PANE}
            keyboard={false}
            interactive={false}
          />
        ),
      )}
    </>
  )
}
