/** Text folded for matching: case- and accent-insensitive ("Élan" finds "elan" and back). */
export function foldText(text: string): string {
  return text.normalize('NFD').replace(/\p{M}/gu, '').toLocaleLowerCase().trim()
}

export interface Matches<T> {
  /** The first `limit` matches: labels starting with the query first, then the rest, each by label. */
  items: T[]
  /** How many match in all. */
  total: number
}

/**
 * The pins and areas whose label contains `query` (all of them when the query is blank). Equal
 * labels go pins first, then by id, so the order never depends on the input's.
 */
export function searchParts<T extends { id: string; label: string; kind?: string }>(
  parts: readonly T[],
  query: string,
  limit = 50,
): Matches<T> {
  const needle = foldText(query)
  const kindRank = (part: T) => (part.kind === 'area' ? 1 : 0)
  const ranked = parts
    .map((part) => ({ part, label: foldText(part.label) }))
    .filter((entry) => entry.label.includes(needle))
    .map((entry) => ({ ...entry, prefix: needle !== '' && entry.label.startsWith(needle) }))
    .sort(
      (a, b) =>
        Number(b.prefix) - Number(a.prefix) ||
        a.label.localeCompare(b.label) ||
        kindRank(a.part) - kindRank(b.part) ||
        a.part.id.localeCompare(b.part.id),
    )
  return { items: ranked.slice(0, limit).map((entry) => entry.part), total: ranked.length }
}
