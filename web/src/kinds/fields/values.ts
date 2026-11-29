import type { FieldMeta } from '../meta'

/** A curated option (stored as its key) or the DM's own value. */
export type Choice = { key: string } | { other: string }

export interface InWorldDate {
  sortKey: number
  display: string
  parts?: { year: number; month?: number; day?: number }
}

/** Names of the accounts the viewer may see in account fields (`PageView.accounts`). */
export type AccountNames = Map<string, string>

/** Titles of the maps the viewer may see in map fields (`PageView.maps`). */
export type MapNames = Map<string, string>

/**
 * Where a map field's link opens each map (ADR-136): on this page's own pin or area there, by map
 * id. A map without one opens as it is.
 */
export type MapTargets = Map<string, { pin: string } | { area: string }>

/** The ids of a list value (map fields); anything else (a malformed value) holds none. */
export function idsOf(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((id): id is string => typeof id === 'string') : []
}

/** A scalar value as text; anything else (a malformed value) renders as nothing. */
export function textOf(value: unknown): string {
  return typeof value === 'string' || typeof value === 'number' ? String(value) : ''
}

/** Whether a field renders as a block (rich text) rather than inline in a list of facts. */
export function isBlockField(field: FieldMeta): boolean {
  return field.type === 'richText' || field.type === 'longText'
}
