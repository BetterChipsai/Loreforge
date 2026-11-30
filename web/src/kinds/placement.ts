import type { PageView } from '@/api/content'
import { type MapLink, type MapSearch, mapHref } from '@/api/maps'

import { idsOf, type MapTargets } from './fields/values'
import { kindMeta, type PageKind } from './meta'
import { sheetData, slotOf } from './sheet'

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
 * The placement each map opens on for this page: an area before a pin, the first of each in the
 * "On maps" order. Maps that depict the page are left out: they are maps of the place itself.
 */
function placementsByMap(derived: PageView['derived']): Map<string, Placement> {
  const depicting = new Set((derived?.maps ?? []).map((map) => map.id))
  const chosen = new Map<string, Placement>()
  for (const placement of placementsOf(derived)) {
    if (depicting.has(placement.map.id)) continue
    const current = chosen.get(placement.map.id)
    if (current === undefined || (placement.kind === 'area' && current.kind === 'pin'))
      chosen.set(placement.map.id, placement)
  }
  return chosen
}

/**
 * Where a page's map links open each map (ADR-136): on the page's own placement there, an area
 * before a pin, the first of each in the "On maps" order. A map that depicts the page gets none:
 * it is a map of the place itself, so it opens as it is (its default view). Everything comes from
 * the viewer's own projection (INV-8).
 */
export function mapTargets(derived: PageView['derived']): MapTargets {
  const targets: MapTargets = new Map()
  for (const [mapId, placement] of placementsByMap(derived)) targets.set(mapId, placementSearch(placement))
  return targets
}

/**
 * The maps a page lists in its map fields (a region's or site's "Maps"), in the DM's order, as the
 * viewer got them: a player's sheet holds only the maps they can see (ADR-136). An id without a
 * title in `page.maps` (a map deleted since, for DMs) is left out.
 */
export function fieldMaps(page: Pick<PageView, 'kind' | 'sheet' | 'maps'>): MapLink[] {
  const titles = new Map((page.maps ?? []).map((map) => [map.id, map.title]))
  const sheet = sheetData(page.sheet)
  const out: MapLink[] = []
  const seen = new Set<string>()
  for (const group of kindMeta(page.kind).groups) {
    for (const field of group.fields) {
      if (field.type !== 'maps') continue
      for (const id of idsOf(slotOf(sheet, group.key, field.key)?.value)) {
        const title = titles.get(id)
        if (title === undefined || seen.has(id)) continue
        seen.add(id)
        out.push({ id, title })
      }
    }
  }
  return out
}

/** Whether a kind's sheet has a map field (regions and sites), from the kind metadata. */
export function hasMapField(kind: PageKind): boolean {
  return kindMeta(kind).groups.some((group) => group.fields.some((field) => field.type === 'maps'))
}

/** Where a page's "Show on map" goes: its own pin or area, or else a map to open (ADR-138). */
export type MapPlace = { kind: 'placement'; placement: Placement } | { kind: 'map'; map: MapLink }

/**
 * The page's place on its maps (ADR-138), from the viewer's own projection (INV-8):
 * 1. the first map the page lists (in the DM's order) that has a placement of this page and
 *    doesn't depict it, on its first area, else its first pin;
 * 2. else the first placement, in the "On maps" order, on any map that doesn't depict the page;
 * 3. else the first listed map, then the first map depicting the page, opened as it is.
 * A map that depicts the page is a map of the place itself: its pins and areas are parts of the
 * place, not the place, so they never count. Without any of these there is nothing to show.
 */
export function placeOnMap(
  page: Pick<PageView, 'kind' | 'sheet' | 'maps' | 'derived'>,
): MapPlace | undefined {
  const listed = fieldMaps(page)
  const byMap = placementsByMap(page.derived)
  for (const map of listed) {
    const placement = byMap.get(map.id)
    if (placement) return { kind: 'placement', placement }
  }
  const depicting = new Set((page.derived?.maps ?? []).map((map) => map.id))
  const anywhere = placementsOf(page.derived).find((placement) => !depicting.has(placement.map.id))
  if (anywhere) return { kind: 'placement', placement: anywhere }
  const map = listed[0] ?? page.derived?.maps?.[0]
  return map ? { kind: 'map', map } : undefined
}
