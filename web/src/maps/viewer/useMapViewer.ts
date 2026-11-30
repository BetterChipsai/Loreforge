import { useCallback, useMemo, useState } from 'react'

import type { MapView } from '@/api/maps'
import { shapeBox } from '@/maps/areaGeometry'
import type { MapFocus, PixelBox } from '@/maps/mapCoords'
import { type PlaceKey, type PlaceRef, refKey } from '@/maps/places'

import { activeFloor, initialLegend, type LegendState, showingPart, toggled } from './legend'
import { findArea, findPin } from './navigation'

/**
 * A request to show a place: centre on a pin's point, or fit an area's box (a new object for every
 * request, so repeats count).
 */
export type CentreRequest = { x: number; y: number } | { box: PixelBox }

export interface MapViewerState {
  legend: LegendState
  /** The pin or area drawn highlighted: the deep link's or the last one found by search. */
  highlight: PlaceKey | null
  /** Where the map opens: on the deep-linked pin or area, if the viewer can see it. */
  focus: MapFocus | null
  /** The last place chosen in the search, to show. */
  centre: CentreRequest | null
  setFloor: (floorId: string | null) => void
  setOverlay: (id: string, on: boolean) => void
  setGroup: (id: string, on: boolean) => void
  /** Shows a pin or an area: switches to its floor, turns its group on, highlights and shows it. */
  choose: (place: PlaceRef) => void
}

/**
 * The place a deep link names, if the viewer can see it: a visible `?pin=` wins over `?area=`, and
 * an unknown or hidden one is ignored, the same as a missing one (INV-4).
 */
function deepPlace(map: MapView, pinId: string | null, areaId: string | null): PlaceRef | undefined {
  const pin = findPin(map, pinId)
  if (pin) return { kind: 'pin', pin }
  const area = findArea(map, areaId)
  return area ? { kind: 'area', area } : undefined
}

function partOf(place: PlaceRef) {
  return place.kind === 'pin' ? place.pin : place.area
}

function opened(map: MapView, place: PlaceRef | undefined): LegendState {
  const legend = initialLegend(map)
  return place ? showingPart(legend, partOf(place)) : legend
}

function request(place: PlaceRef): CentreRequest {
  return place.kind === 'pin' ? { x: place.pin.x, y: place.pin.y } : { box: shapeBox(place.area.shape) }
}

/**
 * The viewer's state for one map (mounted per map, so nothing carries over to another one). A
 * deep link (`?pin=` or `?area=`) opens on its place, with its floor and group shown: centred on a
 * pin, fitted to an area.
 */
export function useMapViewer(map: MapView, pinId: string | null, areaId: string | null): MapViewerState {
  const [legend, setLegend] = useState(() => opened(map, deepPlace(map, pinId, areaId)))
  const [highlight, setHighlight] = useState<PlaceKey | null>(() => {
    const place = deepPlace(map, pinId, areaId)
    return place ? refKey(place) : null
  })
  const [centre, setCentre] = useState<CentreRequest | null>(null)
  // A new deep link to the same map (history, "Show on map") applies like the first one.
  const link = `${pinId ?? ''}|${areaId ?? ''}`
  const [linked, setLinked] = useState(link)
  if (linked !== link) {
    setLinked(link)
    const place = deepPlace(map, pinId, areaId)
    if (place) {
      setLegend((current) => showingPart(current, partOf(place)))
      setHighlight(refKey(place))
    }
  }

  const deep = deepPlace(map, pinId, areaId)
  const pinX = deep?.kind === 'pin' ? deep.pin.x : undefined
  const pinY = deep?.kind === 'pin' ? deep.pin.y : undefined
  const box = deep?.kind === 'area' ? shapeBox(deep.area.shape) : undefined
  const { minX, minY, maxX, maxY } = box ?? {}
  const focus = useMemo<MapFocus | null>(() => {
    if (pinX !== undefined && pinY !== undefined) return { x: pinX, y: pinY, zoom: 0 }
    if (minX !== undefined && minY !== undefined && maxX !== undefined && maxY !== undefined) {
      return { box: { minX, minY, maxX, maxY } }
    }
    return null
  }, [pinX, pinY, minX, minY, maxX, maxY])

  const setFloor = useCallback((floorId: string | null) => {
    setLegend((current) => ({ ...current, floorId }))
  }, [])
  const setOverlay = useCallback((id: string, on: boolean) => {
    setLegend((current) => ({ ...current, overlayIds: toggled(current.overlayIds, id, on) }))
  }, [])
  const setGroup = useCallback((id: string, on: boolean) => {
    setLegend((current) => ({ ...current, groupIds: toggled(current.groupIds, id, on) }))
  }, [])
  const choose = useCallback((place: PlaceRef) => {
    setLegend((current) => showingPart(current, partOf(place)))
    setHighlight(refKey(place))
    setCentre(request(place))
  }, [])

  const floorId = activeFloor(map, legend)
  const shown = useMemo(() => ({ ...legend, floorId }), [legend, floorId])
  return { legend: shown, highlight, focus, centre, setFloor, setOverlay, setGroup, choose }
}
