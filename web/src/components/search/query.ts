import { queryOptions } from '@tanstack/react-query'
import { useEffect, useState } from 'react'

import { fetchClient, unwrap } from '@/api/client'
import type { SearchHit } from '@/api/content'
import type { ViewerScope } from '@/api/viewer'
import type { PageKind } from '@/kinds/meta'

/** How many hits the palette asks for (titles and text together). */
export const PALETTE_LIMIT = 20

/** How long typing has to pause before a search is sent. */
export const SEARCH_DELAY_MS = 150

export interface SearchFilters {
  kind: PageKind | null
  universe: string | null
}

export const NO_FILTERS: SearchFilters = { kind: null, universe: null }

/**
 * The palette's search (`mode=full`: titles first, then text with snippets). The key starts with
 * `['v', viewer]` like every content query, so cached hits for one viewer never answer another
 * and content changes invalidate them.
 */
export const fullSearchKey = (viewer: ViewerScope, q: string, filters: SearchFilters) =>
  ['v', viewer.key, 'searchFull', q, filters.kind, filters.universe] as const

/**
 * While the next answer loads, the last one may stay on screen, but only if it was fetched for the
 * same viewer (a DM switching "view as" must never see another viewer's hits, even for a moment).
 */
export function fetchedFor(
  viewer: ViewerScope,
  query: { queryKey: readonly unknown[] } | undefined,
): boolean {
  return query?.queryKey[0] === 'v' && query.queryKey[1] === viewer.key
}

export const fullSearchQuery = (viewer: ViewerScope, q: string, filters: SearchFilters) =>
  queryOptions({
    queryKey: fullSearchKey(viewer, q, filters),
    queryFn: ({ signal }) =>
      unwrap(
        fetchClient.GET('/api/v1/search', {
          params: {
            query: {
              q,
              mode: 'full',
              limit: PALETTE_LIMIT,
              ...(filters.kind ? { kind: filters.kind } : {}),
              ...(filters.universe ? { universe: filters.universe } : {}),
            },
          },
          headers: viewer.headers,
          signal,
        }),
      ),
    enabled: q.length > 0,
    staleTime: 10_000,
    placeholderData: (previous: SearchHit[] | undefined, previousQuery) =>
      fetchedFor(viewer, previousQuery) ? previous : undefined,
  })

/** Title hits come first and carry no snippet; text hits follow, each with its snippet. */
export function groupHits(hits: readonly SearchHit[]): { titles: SearchHit[]; text: SearchHit[] } {
  return {
    titles: hits.filter((hit) => !hit.snippet),
    text: hits.filter((hit) => !!hit.snippet),
  }
}

/** `value`, once it has stopped changing for `delay` ms. */
export function useDebouncedValue<T>(value: T, delay: number): T {
  const [settled, setSettled] = useState(value)
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), delay)
    return () => clearTimeout(timer)
  }, [value, delay])
  return settled
}
