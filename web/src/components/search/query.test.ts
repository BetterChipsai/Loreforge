import { describe, expect, it } from 'vitest'

import type { SearchHit } from '@/api/content'
import { contentKeys } from '@/api/content'
import { scopeFor } from '@/api/viewer'

import {
  fetchedFor,
  fullSearchKey,
  fullSearchQuery,
  groupHits,
  NO_FILTERS,
  previews,
  type SearchFilters,
} from './query'

const dm = scopeFor({ id: 'dm', role: 'dm' }, null)
const asMira = scopeFor({ id: 'dm', role: 'dm' }, 'mira')
const mira = scopeFor({ id: 'mira', role: 'player' }, null)

function hit(id: string, snippet?: string): SearchHit {
  return { id, title: id, slug: id, kind: 'generic', universeId: 'u', ...(snippet ? { snippet } : {}) }
}

describe('palette search query', () => {
  it('is keyed by the viewer, apart from the title search', () => {
    const key = fullSearchKey(asMira, 'drag', { kind: 'site', universe: 'u' })
    expect(key.slice(0, 2)).toEqual(['v', 'as:mira'])
    expect(fullSearchKey(dm, 'drag', NO_FILTERS)).not.toEqual(fullSearchKey(asMira, 'drag', NO_FILTERS))
    expect(fullSearchKey(dm, 'drag', NO_FILTERS)).not.toEqual(contentKeys.search(dm, 'drag', null))
  })

  it('only runs for a non-empty query', () => {
    expect(fullSearchQuery(mira, '', NO_FILTERS).enabled).toBe(false)
    expect(fullSearchQuery(mira, 'd', NO_FILTERS).enabled).toBe(true)
  })

  it('keeps earlier hits on screen only for the same viewer', () => {
    const query = (viewer: typeof dm) => ({ queryKey: fullSearchKey(viewer, 'old', NO_FILTERS) })
    expect(fetchedFor(asMira, query(asMira))).toBe(true)
    expect(fetchedFor(asMira, query(dm))).toBe(false)
    expect(fetchedFor(dm, query(asMira))).toBe(false)
    expect(fetchedFor(mira, undefined)).toBe(false)

    const placeholder = fullSearchQuery(asMira, 'olde', NO_FILTERS).placeholderData as (
      previous: SearchHit[] | undefined,
      previousQuery: { queryKey: readonly unknown[] } | undefined,
    ) => SearchHit[] | undefined
    const earlier = [hit('a')]
    expect(placeholder(earlier, query(asMira))).toBe(earlier)
    expect(placeholder(earlier, query(dm))).toBeUndefined()
  })

  it('keeps earlier hits on screen only for a related query with the same filters', () => {
    const placeholder = (q: string, filters: SearchFilters) =>
      fullSearchQuery(mira, q, filters).placeholderData as (
        previous: SearchHit[] | undefined,
        previousQuery: { queryKey: readonly unknown[] } | undefined,
      ) => SearchHit[] | undefined
    const earlier = [hit('a')]
    const maren = { queryKey: fullSearchKey(mira, 'Maren', NO_FILTERS) }

    // Typing on, or deleting back, keeps the list while the new answer loads.
    expect(placeholder('maren t', NO_FILTERS)(earlier, maren)).toBe(earlier)
    expect(placeholder('mar', NO_FILTERS)(earlier, maren)).toBe(earlier)
    // A new word, or other filters, would list pages the new search may not find.
    expect(placeholder('t', NO_FILTERS)(earlier, maren)).toBeUndefined()
    expect(placeholder('maren', { kind: 'region', universe: null })(earlier, maren)).toBeUndefined()
    expect(placeholder('maren', { kind: null, universe: 'u' })(earlier, maren)).toBeUndefined()
    expect(placeholder('', NO_FILTERS)(earlier, maren)).toBeUndefined()
  })

  it('tells which queries preview each other', () => {
    expect(previews('drag', 'dragon')).toBe(true)
    expect(previews('Dragon', 'drag')).toBe(true)
    expect(previews('maren', 't')).toBe(false)
    expect(previews('', 'drag')).toBe(false)
    expect(previews('drag', '')).toBe(false)
  })
})

describe('groupHits', () => {
  it('puts title hits first and text hits (with snippets) after, in server order', () => {
    const groups = groupHits([hit('t1'), hit('t2'), hit('x1', 'a b'), hit('x2', 'c')])
    expect(groups.titles.map((h) => h.id)).toEqual(['t1', 't2'])
    expect(groups.text.map((h) => h.id)).toEqual(['x1', 'x2'])
  })
})
