import type { JSONContent } from '@tiptap/core'

import type { Audience } from '@/api/content'
import type { AreaShape, AreaView, LayerView, MapView, MapViewport, PinLink, PinView } from '@/api/maps'
import { kindMeta, type PageKind } from '@/kinds/meta'
import { ALL_PLAYERS, DM_ONLY, intersectAudience, sameAudience } from '@/lib/audience'
import { clampPixel, type MapSpace, toPixel, toRelativeZoom } from '@/maps/mapCoords'

/**
 * What the map editor works out from a map, kept free of React and Leaflet so it is tested alone.
 * The server stays authoritative: audiences computed here only preview a choice before it is saved.
 */

export function floorsOf(map: MapView): LayerView[] {
  return (map.layers ?? []).filter((layer) => layer.kind === 'floor')
}

export function overlaysOf(map: MapView): LayerView[] {
  return (map.layers ?? []).filter((layer) => layer.kind === 'overlay')
}

/** The overlays shown when the map opens. */
export function defaultOverlayIds(map: MapView): Set<string> {
  return new Set(
    overlaysOf(map)
      .filter((layer) => layer.defaultOn)
      .map((layer) => layer.id),
  )
}

/** The floor being edited: the chosen one while it still exists, otherwise the base image (`null`). */
export function activeFloor(map: MapView, chosen: string | null): string | null {
  return chosen !== null && floorsOf(map).some((floor) => floor.id === chosen) ? chosen : null
}

/** The pins on a floor (`null`: on the base image). */
export function pinsOn(map: MapView, floorId: string | null): PinView[] {
  return (map.pins ?? []).filter((pin) => (pin.floorId ?? null) === floorId)
}

export function findPin(map: MapView, id: string): PinView | undefined {
  return (map.pins ?? []).find((pin) => pin.id === id)
}

/** The areas on a floor (`null`: on the base image). */
export function areasOn(map: MapView, floorId: string | null): AreaView[] {
  return (map.areas ?? []).filter((area) => (area.floorId ?? null) === floorId)
}

export function findArea(map: MapView, id: string): AreaView | undefined {
  return (map.areas ?? []).find((area) => area.id === id)
}

/** The map with one pin at a new place (a drag, before the server has answered). */
export function withPinMoved(map: MapView, id: string, x: number, y: number): MapView {
  return { ...map, pins: (map.pins ?? []).map((pin) => (pin.id === id ? { ...pin, x, y } : pin)) }
}

/** The map with one area in a new shape (a drag, before the server has answered). */
export function withAreaShape(map: MapView, id: string, shape: AreaShape): MapView {
  return { ...map, areas: (map.areas ?? []).map((area) => (area.id === id ? { ...area, shape } : area)) }
}

/** Whether a new base or layer image is being processed (the editor then polls for progress). */
export function isProcessing(map: MapView | undefined): boolean {
  if (!map) return false
  if (map.dm?.pendingImage?.status === 'processing') return true
  return (map.layers ?? []).some((layer) => layer.dm?.pendingImage?.status === 'processing')
}

/**
 * What a pin's or an area's containers leave of any audience: the map (with its universe), its
 * group and its floor (SPEC §8). A group or floor that is named but missing counts as DM-only, as on the server.
 */
export function containerAudience(map: MapView, pin: Pick<PinView, 'groupId' | 'floorId'>): Audience {
  let audience = map.dm?.effectiveAudience ?? ALL_PLAYERS
  if (pin.groupId) {
    const group = map.groups?.find((candidate) => candidate.id === pin.groupId)
    audience = intersectAudience(audience, group?.dm?.effectiveAudience ?? DM_ONLY)
  }
  if (pin.floorId) {
    const floor = floorsOf(map).find((candidate) => candidate.id === pin.floorId)
    audience = intersectAudience(audience, floor?.dm?.effectiveAudience ?? DM_ONLY)
  }
  return audience
}

/** A pin's effective audience if it were given `audience` (pin ∩ group ∩ floor ∩ map ∩ universe). */
export function pinEffective(map: MapView, pin: PinView, audience: Audience): Audience {
  return intersectAudience(audience, containerAudience(map, pin))
}

/** An area's effective audience if it were given `audience`, as for pins. */
export function areaEffective(map: MapView, area: AreaView, audience: Audience): Audience {
  return intersectAudience(audience, containerAudience(map, area))
}

/** Drawn with the seal: not every player can see it (shared with the viewer and areas). */
export { isSealed } from '@/maps/places'

/** A document without any text or mention: saved as no description at all. */
export function isBlankDoc(doc: JSONContent | null | undefined): boolean {
  if (!doc) return true
  const visit = (node: JSONContent): boolean => {
    if (node.type === 'mention') return false
    if (node.type === 'text') return (node.text ?? '').trim() === ''
    return (node.content ?? []).every(visit)
  }
  return visit(doc)
}

export type LinkChoice = 'none' | 'page' | 'map'

export function linkChoice(link: PinLink | null | undefined): LinkChoice {
  if (!link) return 'none'
  return 'page' in link ? 'page' : 'map'
}

export function linkedPageId(link: PinLink | null | undefined): string | undefined {
  return link && 'page' in link ? link.page : undefined
}

export function linkedMapId(link: PinLink | null | undefined): string | undefined {
  return link && 'map' in link ? link.map : undefined
}

/** The pins (or areas) whose label contains `query` (any case), by label. */
export function matchParts<T extends { id: string; label: string }>(parts: readonly T[], query: string): T[] {
  const needle = query.trim().toLocaleLowerCase()
  return parts
    .filter((part) => needle === '' || part.label.toLocaleLowerCase().includes(needle))
    .sort((a, b) => a.label.localeCompare(b.label) || a.id.localeCompare(b.id))
}

/**
 * The audience several pins (or areas) share, as the starting point of "Reveal to…"; DM-only when
 * they differ.
 */
export function sharedAudience(parts: readonly { dm?: { audience: Audience } | null }[]): Audience {
  const [first, ...rest] = parts.map((part) => part.dm?.audience ?? DM_ONLY)
  if (!first) return DM_ONLY
  return rest.every((audience) => sameAudience(audience, first)) ? first : DM_ONLY
}

/**
 * The view Leaflet shows (its centre and zoom) as a map viewport: base-image pixels, kept on the
 * image, and a zoom relative to the native size.
 */
export function viewportOf(space: MapSpace, lat: number, lng: number, zoom: number): MapViewport {
  const point = toPixel(space, lat, lng)
  const { x, y } = clampPixel(space, point.x, point.y)
  return { x: Math.round(x), y: Math.round(y), zoom: toRelativeZoom(space, zoom) }
}

/** The kind a page made from a pin starts as (SPEC §8). */
export const PIN_PAGE_KIND: PageKind = 'site'

/** The kind a page made from an area starts as (ADR-135). */
export const AREA_PAGE_KIND: PageKind = 'region'

/**
 * Where a page of `kind` made from a pin or an area goes: under the page the map depicts, if it may
 * sit there.
 */
export function partPageParent(map: MapView, kind: PageKind): MapView['depicts'] {
  const depicts = map.depicts
  return depicts && kindMeta(kind).allowedParents.includes(depicts.kind) ? depicts : undefined
}

/** The name it had while only pins made pages. */
export const pinPageParent = partPageParent

/** A pixel coordinate typed by the DM, or `undefined` when it isn't a number on the image. */
export function parseCoordinate(text: string, max: number): number | undefined {
  const value = Number(text.trim().replace(',', '.'))
  if (text.trim() === '' || !Number.isFinite(value) || value < 0 || value > max) return undefined
  return value
}

/** A size in pixels typed by the DM (a width, a radius), or `undefined` unless it is 1 to `max`. */
export function parseSize(text: string, max: number): number | undefined {
  const value = Number(text.trim().replace(',', '.'))
  if (text.trim() === '' || !Number.isFinite(value) || value < 1 || value > max) return undefined
  return value
}

/** A move in pixels typed by the DM (negative: left or up), or `undefined` when it isn't a number. */
export function parseOffset(text: string): number | undefined {
  const value = Number(text.trim().replace(',', '.').replace('−', '-'))
  if (text.trim() === '' || !Number.isFinite(value)) return undefined
  return value
}
