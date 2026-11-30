import type { Audience } from '@/api/content'
import type { AreaView, PinView } from '@/api/maps'

/**
 * The places on a map a viewer can point at: pins and areas (ADR-135). They share one key space,
 * so a highlight, a selection or a list can hold both without their ids ever meeting.
 */
export type PlaceKind = 'pin' | 'area'

/** `pin:<id>` or `area:<id>`. */
export type PlaceKey = `${PlaceKind}:${string}`

/** A pin or an area, with its kind. */
export type PlaceRef = { kind: 'pin'; pin: PinView } | { kind: 'area'; area: AreaView }

export function placeKey(kind: PlaceKind, id: string): PlaceKey {
  return `${kind}:${id}`
}

/** The kind and id in a key; `null` for anything that isn't one. */
export function parsePlaceKey(key: string): { kind: PlaceKind; id: string } | null {
  const colon = key.indexOf(':')
  const kind = key.slice(0, colon)
  const id = key.slice(colon + 1)
  if (colon < 0 || id === '' || (kind !== 'pin' && kind !== 'area')) return null
  return { kind, id }
}

/** The key of a pin or an area. */
export function refKey(ref: PlaceRef): PlaceKey {
  return ref.kind === 'pin' ? placeKey('pin', ref.pin.id) : placeKey('area', ref.area.id)
}

/**
 * Drawn with the seal (DESIGN.md): not every player can see it. Only DM views carry `dm`, so a
 * player's map, and a DM's view as a player, never show one.
 */
export function isSealed(part: { dm?: { effectiveAudience: Audience } | null }): boolean {
  return part.dm !== undefined && part.dm !== null && part.dm.effectiveAudience.kind !== 'allPlayers'
}
