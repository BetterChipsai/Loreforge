import { useCallback, useMemo, useState } from 'react'

import type { MapView, PinView } from '@/api/maps'
import type { MapFocus } from '@/maps/MapCanvas'

import { activeFloor, initialLegend, type LegendState, showingPin, toggled } from './legend'
import { findPin } from './navigation'

/** A request to centre the map on a point (a new object for every request, so repeats count). */
export interface CentreRequest {
  x: number
  y: number
}

export interface MapViewerState {
  legend: LegendState
  /** The pin drawn highlighted: the deep link's or the last one found by search. */
  highlightId: string | null
  /** Where the map opens: centred on the deep-linked pin, if the viewer can see it. */
  focus: MapFocus | null
  /** The last pin chosen in the search, to centre on. */
  centre: CentreRequest | null
  setFloor: (floorId: string | null) => void
  setOverlay: (id: string, on: boolean) => void
  setGroup: (id: string, on: boolean) => void
  /** Shows a pin: switches to its floor, turns its group on, highlights and centres on it. */
  choose: (pin: PinView) => void
}

function opened(map: MapView, pin: PinView | undefined): LegendState {
  const legend = initialLegend(map)
  return pin ? showingPin(legend, pin) : legend
}

/**
 * The viewer's state for one map (mounted per map, so nothing carries over to another one). A
 * deep link (`?pin=`) opens on its pin, with the pin's floor and group shown; an unknown or hidden
 * pin is ignored.
 */
export function useMapViewer(map: MapView, pinId: string | null): MapViewerState {
  const [legend, setLegend] = useState(() => opened(map, findPin(map, pinId)))
  const [highlightId, setHighlightId] = useState(() => findPin(map, pinId)?.id ?? null)
  const [centre, setCentre] = useState<CentreRequest | null>(null)
  // A new deep link to the same map (history, "Show on map") applies like the first one.
  const [linked, setLinked] = useState(pinId)
  if (linked !== pinId) {
    setLinked(pinId)
    const pin = findPin(map, pinId)
    if (pin) {
      setLegend((current) => showingPin(current, pin))
      setHighlightId(pin.id)
    }
  }

  const deepPin = findPin(map, pinId)
  const focusX = deepPin?.x
  const focusY = deepPin?.y
  const focus = useMemo(
    () => (focusX !== undefined && focusY !== undefined ? { x: focusX, y: focusY, zoom: 0 } : null),
    [focusX, focusY],
  )

  const setFloor = useCallback((floorId: string | null) => {
    setLegend((current) => ({ ...current, floorId }))
  }, [])
  const setOverlay = useCallback((id: string, on: boolean) => {
    setLegend((current) => ({ ...current, overlayIds: toggled(current.overlayIds, id, on) }))
  }, [])
  const setGroup = useCallback((id: string, on: boolean) => {
    setLegend((current) => ({ ...current, groupIds: toggled(current.groupIds, id, on) }))
  }, [])
  const choose = useCallback((pin: PinView) => {
    setLegend((current) => showingPin(current, pin))
    setHighlightId(pin.id)
    setCentre({ x: pin.x, y: pin.y })
  }, [])

  const floorId = activeFloor(map, legend)
  const shown = useMemo(() => ({ ...legend, floorId }), [legend, floorId])
  return { legend: shown, highlightId, focus, centre, setFloor, setOverlay, setGroup, choose }
}
