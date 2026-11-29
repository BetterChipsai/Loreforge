import { pageHref } from '@/api/content'
import { type AreaView, mapHref, type MapLink, type MapView, type PinView } from '@/api/maps'

/**
 * What activating a pin or an area does (SPEC §8, ADR-135): open its linked page if the viewer can
 * see it, else its linked map (a drill-down that remembers the way back), else show its own label
 * and description. The server only sends links the viewer may follow, so this is never a control.
 */
export type PartTarget =
  | { kind: 'page'; href: ReturnType<typeof pageHref> }
  | { kind: 'map'; href: ReturnType<typeof mapHref> }
  | { kind: 'popover' }

export function partTarget(part: Pick<PinView, 'linkPage' | 'linkMap'>, mapId: string): PartTarget {
  if (part.linkPage) return { kind: 'page', href: pageHref(part.linkPage) }
  if (part.linkMap) return { kind: 'map', href: mapHref(part.linkMap.id, { from: mapId }) }
  return { kind: 'popover' }
}

/**
 * Where "back" leads from a map: the map a drill-down came from while the viewer can see it, else
 * the page the map depicts, else the list of maps. `from` is the drill-down's map once it has
 * loaded for the viewer; `null` without one, or when it is hidden or gone.
 */
export type WayBack =
  | { kind: 'map'; title: string; href: ReturnType<typeof mapHref> }
  | { kind: 'page'; title: string; href: ReturnType<typeof pageHref> }
  | { kind: 'maps' }

export function wayBack(map: MapView, from: MapLink | null): WayBack {
  if (from && from.id !== map.id) return { kind: 'map', title: from.title, href: mapHref(from.id) }
  if (map.depicts) return { kind: 'page', title: map.depicts.title, href: pageHref(map.depicts) }
  return { kind: 'maps' }
}

/** A pin by id, if the viewer can see it (unknown and hidden ids are the same: absent). */
export function findPin(map: MapView, pinId: string | null): PinView | undefined {
  return pinId ? map.pins?.find((pin) => pin.id === pinId) : undefined
}

/** An area by id, if the viewer can see it (unknown and hidden ids are the same: absent). */
export function findArea(map: MapView, areaId: string | null): AreaView | undefined {
  return areaId ? map.areas?.find((area) => area.id === areaId) : undefined
}
