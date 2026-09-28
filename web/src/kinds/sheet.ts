import type { Audience, UpdatePageRequest } from '@/api/content'
import { DM_ONLY, intersectAudience } from '@/lib/audience'

import { conditionFor, type FieldMeta, type GroupMeta, kindMeta, type PageKind } from './meta'

/** A field's slot: its value (absent when empty or hidden) and its own audience (DMs only). */
export interface Slot {
  value?: unknown
  audience?: Audience
}

export type SectionData = Record<string, unknown> & { audience?: Audience }

/** A sheet as JSON, by group key (the `kind` tag is dropped; the page knows its kind). */
export type SheetData = Record<string, SectionData>

export function sheetData(sheet: unknown): SheetData {
  if (!sheet || typeof sheet !== 'object') return {}
  const copy = { ...(sheet as Record<string, SectionData>) }
  delete copy.kind
  return copy
}

/**
 * The sheet as a request body. The generated union is checked by the server field by field
 * (ADR-075), so the client works on the loose shape and tags it with its kind here.
 */
export function sheetRequest(kind: PageKind, sheet: SheetData): UpdatePageRequest['sheet'] {
  return { ...sheet, kind } as unknown as UpdatePageRequest['sheet']
}

export function slotOf(sheet: SheetData, group: string, field: string): Slot | undefined {
  return sheet[group]?.[field] as Slot | undefined
}

function isEmptyValue(value: unknown): boolean {
  if (value === undefined || value === null) return true
  if (typeof value === 'string') return value.trim() === ''
  if (Array.isArray(value)) return value.length === 0
  if (typeof value === 'object' && (value as { type?: string }).type === 'doc') {
    const content = (value as { content?: unknown[] }).content ?? []
    return content.length === 0 || JSON.stringify(content) === '[{"type":"paragraph"}]'
  }
  return false
}

/** The sheet with one slot replaced; an empty slot (no value, no audience) is removed. */
export function withSlot(sheet: SheetData, group: string, field: string, slot: Slot | undefined): SheetData {
  const section: SectionData = { ...(sheet[group] ?? {}) }
  const next: Slot = { ...(slot ?? {}) }
  if (isEmptyValue(next.value)) delete next.value
  if (!next.audience) delete next.audience
  if (next.value === undefined && next.audience === undefined) delete section[field]
  else section[field] = next
  const out = { ...sheet, [group]: section }
  if (Object.keys(section).length === 0) delete out[group]
  return out
}

export function sectionAudience(sheet: SheetData, group: string): Audience | undefined {
  return sheet[group]?.audience
}

export function withSectionAudience(
  sheet: SheetData,
  group: string,
  audience: Audience | undefined,
): SheetData {
  const section: SectionData = { ...(sheet[group] ?? {}) }
  if (audience) section.audience = audience
  else delete section.audience
  const out = { ...sheet, [group]: section }
  if (Object.keys(section).length === 0) delete out[group]
  return out
}

/** Whether the section has any value (audience-only slots don't count). */
export function sectionHasValues(sheet: SheetData, group: GroupMeta): boolean {
  return group.fields.some((field) => slotOf(sheet, group.key, field.key)?.value !== undefined)
}

/** A field's own audience, with its DM-only default (ADR-076). */
export function ownAudience(field: FieldMeta, slot: Slot | undefined): Audience | undefined {
  return slot?.audience ?? (field.defaultAudience === 'dm' ? DM_ONLY : undefined)
}

function narrow(own: Audience | undefined, container: Audience): Audience {
  return own ? intersectAudience(own, container) : container
}

/** Whether a conditioned group or field is open for players (e.g. Divine needs a deity). */
export function conditionMet(kind: PageKind, sheet: SheetData, group: string, field?: string): boolean {
  const condition = conditionFor(kind, group, field)
  if (!condition) return true
  const deciding = slotOf(sheet, condition.when[0], condition.when[1])?.value as { key?: string } | undefined
  return deciding?.key === condition.equals
}

/**
 * The effective audience of a section or field, as the editor shows it (INV-3): page ∩ section
 * ∩ condition ∩ field. The server computes the same when projecting; this only explains it.
 */
export function effectiveAudience(
  kind: PageKind,
  sheet: SheetData,
  page: Audience,
  group: string,
  field?: FieldMeta,
): Audience {
  const meta = kindMeta(kind).groups.find((candidate) => candidate.key === group)
  if (meta?.dmOnly) return DM_ONLY
  let audience = narrow(sectionAudience(sheet, group), page)
  const condition = conditionFor(kind, group, field?.key)
  if (condition) {
    if (!conditionMet(kind, sheet, group, field?.key)) return DM_ONLY
    const decidingGroup = kindMeta(kind).groups.find((candidate) => candidate.key === condition.when[0])
    const decidingField = decidingGroup?.fields.find((candidate) => candidate.key === condition.when[1])
    if (decidingField) {
      audience = narrow(sectionAudience(sheet, condition.when[0]), audience)
      audience = narrow(
        ownAudience(decidingField, slotOf(sheet, condition.when[0], condition.when[1])),
        audience,
      )
    }
  }
  if (field) audience = narrow(ownAudience(field, slotOf(sheet, group, field.key)), audience)
  return audience
}
