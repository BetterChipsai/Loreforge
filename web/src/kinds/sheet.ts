import type { Audience, UpdatePageRequest } from '@/api/content'
import { ALL_PLAYERS, DM_ONLY, intersectAudience, sameAudience } from '@/lib/audience'

import {
  type ConditionMeta,
  conditionFor,
  type FieldMeta,
  type GroupMeta,
  kindMeta,
  type PageKind,
  type RelationKind,
  relationMeta,
} from './meta'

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
 * What a condition lets through (the server's gate): nobody but DMs while it is unmet, else those
 * who can see the deciding field (its section ∩ its own audience).
 */
function conditionGate(kind: PageKind, sheet: SheetData, condition: ConditionMeta): Audience {
  const [group, field] = condition.when
  const deciding = slotOf(sheet, group, field)
  if ((deciding?.value as { key?: string } | undefined)?.key !== condition.equals) return DM_ONLY
  const decidingField = kindMeta(kind)
    .groups.find((candidate) => candidate.key === group)
    ?.fields.find((candidate) => candidate.key === field)
  if (!decidingField) return ALL_PLAYERS
  return narrow(ownAudience(decidingField, deciding), narrow(sectionAudience(sheet, group), ALL_PLAYERS))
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
  if (condition) audience = intersectAudience(audience, conditionGate(kind, sheet, condition))
  if (field) audience = narrow(ownAudience(field, slotOf(sheet, group, field.key)), audience)
  return audience
}

/**
 * The condition that makes a section or field narrower than its own audience and containers
 * would (ADR-077): it is met, but players see the slot only if they can see the deciding field.
 * Revealing the slot itself changes nothing then; the deciding field has to be revealed.
 */
export function narrowingCondition(
  kind: PageKind,
  sheet: SheetData,
  page: Audience,
  group: string,
  field?: FieldMeta,
): ConditionMeta | undefined {
  const condition = conditionFor(kind, group, field?.key)
  // A field in a conditioned section is narrowed with its section: the section explains it.
  if (!condition || condition.field !== (field?.key ?? null)) return undefined
  if (!conditionMet(kind, sheet, group, field?.key)) return undefined
  const container = field ? effectiveAudience(kind, sheet, page, group) : page
  const own = field ? ownAudience(field, slotOf(sheet, group, field.key)) : sectionAudience(sheet, group)
  const ungated = narrow(own, container)
  return sameAudience(ungated, effectiveAudience(kind, sheet, page, group, field)) ? undefined : condition
}

/**
 * The gate a sheet puts on relations of one kind at one end (ADR-023), as the server computes
 * it: the sections showing that kind's relation-backed fields, with their conditions. `undefined`
 * when nothing narrows them.
 */
export function relationGate(
  kind: PageKind,
  sheet: SheetData,
  relationKind: RelationKind,
  side: 'source' | 'target',
): Audience | undefined {
  const meta = kindMeta(kind)
  let gate: Audience | undefined
  for (const field of meta.relationFields) {
    if (!field.kinds.includes(relationKind)) continue
    // A symmetric relation reads the same from both ends, so its fields gate both.
    if (!relationMeta(relationKind).symmetric && field.side !== side) continue
    let local = effectiveAudience(kind, sheet, ALL_PLAYERS, field.group)
    for (const condition of meta.conditions) {
      if (condition.group === field.group && condition.field === field.key)
        local = intersectAudience(local, conditionGate(kind, sheet, condition))
    }
    if (local.kind === 'allPlayers') continue
    gate = gate ? intersectAudience(gate, local) : local
  }
  return gate
}
