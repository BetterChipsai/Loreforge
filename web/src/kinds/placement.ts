import type { PageView } from '@/api/content'
import { type MapLink, type MapSearch, mapHref } from '@/api/maps'

import type { MapTargets } from './fields/values'

/** What marks a page on a map: a pin or an area linking to it (SPEC §8, ADR-134). */
export type PlacementKind = 'pin' | 'area'

/** One visible pin or area that links to a page, as the page lists it ("On maps"). */
export interface Placement {
  kind: PlacementKind
  id: string
  label: string
  map: MapLink
}

/**
 * Rust's string order, which the server sorts by: code point by code point (the order of UTF-8
 * bytes). It is the order of UTF-16 code units except for characters beyond U+FFFF, which sort
 * after U+E000–U+FFFF here as they do on the server. Never `localeCompare`, whose order depends
 * on the browser's language and would interleave the server's lists differently.
 */
function compareText(a: string, b: string): number {
  const length = Math.min(a.length, b.length)
  for (let i = 0; i < length; i++) {
    // Equal up to `i`, so both strings are at the start of a character here.
    const x = a.codePointAt(i) ?? 0
    const y = b.codePointAt(i) ?? 0
    if (x !== y) return x < y ? -1 : 1
    if (x > 0xffff) i++
  }
  return a.length - b.length
}

/**
 * The server's order for "On maps" (`maps::views::placed`): map title ignoring case, then map id,
 * then label ignoring case; then kind (areas before pins) and id, so ties between a pin and an
 * area always fall the same way.
 */
function comparePlacements(a: Placement, b: Placement): number {
  return (
    compareText(a.map.title.toLowerCase(), b.map.title.toLowerCase()) ||
    compareText(a.map.id, b.map.id) ||
    compareText(a.label.toLowerCase(), b.label.toLowerCase()) ||
    compareText(a.kind, b.kind) ||
    compareText(a.id, b.id)
  )
}

/**
 * The pins and areas linking to a page, merged into one list in the server's order. Both come
 * from the viewer's own projection (INV-8): a hidden pin or area is simply not there.
 */
export function placementsOf(derived: PageView['derived']): Placement[] {
  const pins = (derived?.pins ?? []).map((pin): Placement => ({
    kind: 'pin',
    id: pin.pinId,
    label: pin.label,
    map: pin.map,
  }))
  const areas = (derived?.areas ?? []).map((area): Placement => ({
    kind: 'area',
    id: area.areaId,
    label: area.label,
    map: area.map,
  }))
  return [...pins, ...areas].sort(comparePlacements)
}

/** The map's deep link to a placement: `?pin=` centres on a pin, `?area=` fits an area (ADR-135). */
export function placementSearch(placement: Placement): { pin: string } | { area: string } {
  return placement.kind === 'pin' ? { pin: placement.id } : { area: placement.id }
}

/** The map, opened on the placement; `from` is the map a drill-down came from, if any. */
export function placementHref(placement: Placement, from?: string): ReturnType<typeof mapHref> {
  const search: MapSearch = placementSearch(placement)
  return mapHref(placement.map.id, from === undefined ? search : { ...search, from })
}

/**
 * Where a page's map links open each map (ADR-136): on the page's own placement there, an area
 * before a pin, the first of each in the "On maps" order. A map that depicts the page gets none:
 * it is a map of the place itself, so it opens as it is (its default view). Everything comes from
 * the viewer's own projection (INV-8).
 */
export function mapTargets(derived: PageView['derived']): MapTargets {
  const depicting = new Set((derived?.maps ?? []).map((map) => map.id))
  const targets: MapTargets = new Map()
  for (const placement of placementsOf(derived)) {
    if (depicting.has(placement.map.id)) continue
    const chosen = targets.get(placement.map.id)
    if (chosen === undefined || (placement.kind === 'area' && 'pin' in chosen))
      targets.set(placement.map.id, placementSearch(placement))
  }
  return targets
}
