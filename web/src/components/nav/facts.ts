import type { PageListItem } from '@/api/relations'
import { kindMeta, type ListFactMeta, type PageKind } from '@/kinds/meta'

export type ListFilter = 'type' | 'status'

/** A value a list can be filtered by: the query parameter, and how to label it. */
export interface FilterOption {
  /** Sent as the filter parameter: an option key, or the DM's own value. */
  value: string
  /** An option key to translate, or `undefined` for the DM's own value (shown as is). */
  optionKey: string | undefined
}

/** The fact a kind's list filters on (e.g. characters' `quickFacts.characterType` for `type`). */
export function filterFact(kind: PageKind, filter: ListFilter): ListFactMeta | undefined {
  return kindMeta(kind).listFacts.find((fact) => fact.filter === filter)
}

/** One list fact of an item as the viewer may see it, as a filter value. */
export function factOption(item: PageListItem, fact: ListFactMeta): FilterOption | undefined {
  const value = item.facts?.find((candidate) => candidate.key === `${fact.group}.${fact.field}`)?.value
  if (!value) return undefined
  if ('choice' in value)
    return 'key' in value.choice
      ? { value: value.choice.key, optionKey: value.choice.key }
      : { value: value.choice.other, optionKey: undefined }
  if ('text' in value) return { value: value.text, optionKey: undefined }
  return { value: String(value.number), optionKey: undefined }
}

/**
 * The values a filter offers: only those on the pages the viewer sees (so a filter can never name
 * a hidden value), curated options first in their catalogue order, then the DM's own values.
 */
export function filterOptions(
  items: readonly PageListItem[],
  kind: PageKind,
  filter: ListFilter,
): FilterOption[] {
  const fact = filterFact(kind, filter)
  if (!fact) return []
  const seen = new Map<string, FilterOption>()
  for (const item of items) {
    const option = factOption(item, fact)
    if (option && !seen.has(option.value)) seen.set(option.value, option)
  }
  const field = kindMeta(kind)
    .groups.find((group) => group.key === fact.group)
    ?.fields.find((candidate) => candidate.key === fact.field)
  // Grouped fields (site types) list their options by group.
  const catalogue = [
    ...(field?.options ?? []),
    ...(field?.optionGroups ?? []).flatMap((group) => group.options),
  ]
  const rank = (option: FilterOption) => {
    const index = option.optionKey === undefined ? -1 : catalogue.indexOf(option.optionKey)
    return index === -1 ? catalogue.length : index
  }
  return [...seen.values()].sort((a, b) => rank(a) - rank(b) || a.value.localeCompare(b.value))
}

/** The tags on the pages the viewer sees, by name. */
export function tagOptions(items: readonly PageListItem[]): string[] {
  const names = new Set(items.flatMap((item) => (item.tags ?? []).map((tag) => tag.name)))
  return [...names].sort((a, b) => a.localeCompare(b))
}

/** A session log's number, if the viewer may see it. */
export function sessionNumber(item: PageListItem): number | undefined {
  const value = item.facts?.find((fact) => fact.key === 'session.number')?.value
  return value && 'number' in value ? value.number : undefined
}
