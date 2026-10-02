import type { PinView } from '@/api/maps'

/** Text folded for matching: case- and accent-insensitive ("Élan" finds "elan" and back). */
export function foldText(text: string): string {
  return text.normalize('NFD').replace(/\p{M}/gu, '').toLocaleLowerCase().trim()
}

export interface PinMatches {
  /** The first `limit` matches: labels starting with the query first, then the rest, each by label. */
  pins: PinView[]
  /** How many pins match in all. */
  total: number
}

/** The map's pins whose label contains `query` (all of them when the query is blank). */
export function searchPins(pins: readonly PinView[], query: string, limit = 50): PinMatches {
  const needle = foldText(query)
  const ranked = pins
    .map((pin) => ({ pin, label: foldText(pin.label) }))
    .filter((entry) => entry.label.includes(needle))
    .map((entry) => ({ ...entry, prefix: needle !== '' && entry.label.startsWith(needle) }))
    .sort(
      (a, b) =>
        Number(b.prefix) - Number(a.prefix) ||
        a.label.localeCompare(b.label) ||
        a.pin.id.localeCompare(b.pin.id),
    )
  return { pins: ranked.slice(0, limit).map((entry) => entry.pin), total: ranked.length }
}
