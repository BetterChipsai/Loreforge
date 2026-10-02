import type { Map as LeafletMap } from 'leaflet'
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef } from 'react'
import { useMap } from 'react-leaflet'

import type { MapView, PinView } from '@/api/maps'
import { MapCanvas } from '@/maps/MapCanvas'
import { mapSpace } from '@/maps/mapCoords'
import { PinMarker } from '@/maps/PinMarker'

import { isSealed, pinsOn } from './editorModel'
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
  const latest = useRef(onActivate)
  useLayoutEffect(() => {
    latest.current = onActivate
  })
  // Click, Enter or Space selects a pin; with Shift, Ctrl or Cmd held, it adds the pin.
  const activate = useCallback(
    (pin: PinView, _element: HTMLElement, event: MouseEvent | KeyboardEvent) =>
      latest.current(pin, additive(event)),
    [],
  )
  const image = map.image
  const space = useMemo(() => (image ? mapSpace(image) : null), [image])
  const groups = useMemo(() => new Map((map.groups ?? []).map((group) => [group.id, group])), [map.groups])
  const pins = useMemo(() => pinsOn(map, floorId), [map, floorId])

  return (
    <div className={className}>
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
