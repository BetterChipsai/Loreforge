import type { Map as LeafletMap } from 'leaflet'
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef } from 'react'
import { useMap } from 'react-leaflet'

import type { MapView, PinView } from '@/api/maps'
import { MapCanvas } from '@/maps/MapCanvas'
import { mapSpace } from '@/maps/mapCoords'
import { PinMarker } from '@/maps/PinMarker'

import { findPin, isSealed, pinsOn } from './editorModel'
import type { PinSelection } from './selection'

/**
 * Hands the Leaflet map to the editor (for the current view, the centre and panning to a pin) and
 * turns off Shift-drag box zoom, since Shift-click selects pins here.
 */
function LeafletBridge({ onReady }: { onReady: (map: LeafletMap | null) => void }) {
  const leaflet = useMap()
  useEffect(() => {
    leaflet.boxZoom.disable()
    onReady(leaflet)
    return () => onReady(null)
  }, [leaflet, onReady])
  return null
}

function additive(event: MouseEvent | KeyboardEvent): boolean {
  return event.shiftKey || event.ctrlKey || event.metaKey
}

export interface EditorCanvasProps {
  map: MapView
  floorId: string | null
  overlayIds: ReadonlySet<string>
  selection: PinSelection
  label: string
  onMapClick: (x: number, y: number) => void
  /** A pin was clicked (or Enter pressed on it); `additive` with Shift, Ctrl or Cmd held. */
  onActivate: (pin: PinView, additive: boolean) => void
  onMove: (pin: PinView, x: number, y: number) => void
  onLeaflet: (map: LeafletMap | null) => void
  className?: string
}

/**
 * The editor's map: every pin of the floor being edited (DMs see them all), draggable, sealed when
 * not every player can see it, and marked when selected.
 */
export function EditorCanvas({
  map,
  floorId,
  overlayIds,
  selection,
  label,
  onMapClick,
  onActivate,
  onMove,
  onLeaflet,
  className,
}: EditorCanvasProps) {
  const wrapper = useRef<HTMLDivElement>(null)
  const latest = useRef({ map, onActivate })
  useLayoutEffect(() => {
    latest.current = { map, onActivate }
  })
  // Whether Shift, Ctrl or Cmd was held for the click that activates a pin. Pin markers don't say,
  // so the click is seen on its way down (capture), before Leaflet handles it.
  const held = useRef(false)

  useEffect(() => {
    const element = wrapper.current
    if (!element) return
    const remember = (event: MouseEvent) => {
      held.current = additive(event)
    }
    // Enter or Space on a focused pin selects it, like a click (with Shift or Ctrl, adds it).
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Enter' && event.key !== ' ') return
      const target = event.target
      if (!(target instanceof HTMLElement) || !target.classList.contains('leaflet-marker-icon')) return
      const id = target.querySelector('[data-pin-id]')?.getAttribute('data-pin-id')
      const pin = id ? findPin(latest.current.map, id) : undefined
      if (!pin) return
      // Also keeps Leaflet from seeing a keypress for the same key.
      event.preventDefault()
      latest.current.onActivate(pin, additive(event))
    }
    element.addEventListener('click', remember, true)
    element.addEventListener('keydown', onKey)
    return () => {
      element.removeEventListener('click', remember, true)
      element.removeEventListener('keydown', onKey)
    }
  }, [])

  const activate = useCallback((pin: PinView) => latest.current.onActivate(pin, held.current), [])
  const image = map.image
  const space = useMemo(() => (image ? mapSpace(image) : null), [image])
  const groups = useMemo(() => new Map((map.groups ?? []).map((group) => [group.id, group])), [map.groups])
  const pins = useMemo(() => pinsOn(map, floorId), [map, floorId])

  return (
    <div ref={wrapper} className={className}>
      <MapCanvas
        map={map}
        floorId={floorId}
        overlayIds={overlayIds}
        label={label}
        onMapClick={onMapClick}
        className="size-full"
      >
        <LeafletBridge onReady={onLeaflet} />
        {space
          ? pins.map((pin) => (
              <PinMarker
                key={pin.id}
                pin={pin}
                group={pin.groupId ? groups.get(pin.groupId) : undefined}
                space={space}
                selected={selection.ids.has(pin.id)}
                sealed={isSealed(pin)}
                draggable
                onActivate={activate}
                onMove={onMove}
              />
            ))
          : null}
      </MapCanvas>
    </div>
  )
}
