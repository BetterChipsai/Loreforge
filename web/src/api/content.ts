import { queryOptions, type QueryClient } from '@tanstack/react-query'

import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'
import type { ViewerScope } from './viewer'

export type Audience = components['schemas']['Audience']
export type PageView = components['schemas']['PageView']
export type PageDmView = components['schemas']['PageDmView']
export type PageLink = components['schemas']['PageLinkView']
export type UniverseView = components['schemas']['UniverseView']
export type TreeNode = components['schemas']['TreeNodeView']
export type SearchHit = components['schemas']['SearchHitView']
export type RevisionSummary = components['schemas']['RevisionSummaryView']
export type RevisionDetail = components['schemas']['RevisionDetailView']
export type TrashedPage = components['schemas']['TrashedPageView']
export type TagAdmin = components['schemas']['TagAdminView']
export type StillHidden = components['schemas']['StillHiddenView']
export type UpdatePageRequest = components['schemas']['UpdatePageRequest']

/**
 * Content queries. Keys start with `['v', viewer]` (SPEC §2: query keys include the effective
 * viewer), and each request sends the same viewer's `X-View-As`, so key and data always agree.
 */
export const contentKeys = {
  all: ['v'] as const,
  universes: (viewer: ViewerScope) => ['v', viewer.key, 'universes'] as const,
  universe: (viewer: ViewerScope, id: string) => ['v', viewer.key, 'universe', id] as const,
  tree: (viewer: ViewerScope, id: string) => ['v', viewer.key, 'tree', id] as const,
  page: (viewer: ViewerScope, id: string) => ['v', viewer.key, 'page', id] as const,
  search: (viewer: ViewerScope, q: string, universe: string | null) =>
    ['v', viewer.key, 'search', q, universe] as const,
}

export const universesQuery = (viewer: ViewerScope) =>
  queryOptions({
    queryKey: contentKeys.universes(viewer),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/universes', { headers: viewer.headers })),
  })

export const universeQuery = (viewer: ViewerScope, id: string) =>
  queryOptions({
    queryKey: contentKeys.universe(viewer, id),
    queryFn: () =>
      unwrap(
        fetchClient.GET('/api/v1/universes/{id}', { params: { path: { id } }, headers: viewer.headers }),
      ),
  })

export const treeQuery = (viewer: ViewerScope, id: string) =>
  queryOptions({
    queryKey: contentKeys.tree(viewer, id),
    queryFn: () =>
      unwrap(
        fetchClient.GET('/api/v1/universes/{id}/tree', { params: { path: { id } }, headers: viewer.headers }),
      ),
  })

export const pageQuery = (viewer: ViewerScope, id: string) =>
  queryOptions({
    queryKey: contentKeys.page(viewer, id),
    queryFn: () =>
      unwrap(fetchClient.GET('/api/v1/pages/{id}', { params: { path: { id } }, headers: viewer.headers })),
  })

export const searchQuery = (viewer: ViewerScope, q: string, universe: string | null) =>
  queryOptions({
    queryKey: contentKeys.search(viewer, q, universe),
    queryFn: ({ signal }) =>
      unwrap(
        fetchClient.GET('/api/v1/search', {
          params: { query: { q, ...(universe ? { universe } : {}), limit: 12 } },
          headers: viewer.headers,
          signal,
        }),
      ),
    staleTime: 10_000,
  })

/** DM-only lists. They are never fetched while viewing as a player. */
export const trashQuery = queryOptions({
  queryKey: ['dm', 'trash'],
  queryFn: () => unwrap(fetchClient.GET('/api/v1/trash')),
})

export const tagsQuery = queryOptions({
  queryKey: ['dm', 'tags'],
  queryFn: () => unwrap(fetchClient.GET('/api/v1/tags')),
})

export const revisionsQuery = (pageId: string) =>
  queryOptions({
    queryKey: ['dm', 'revisions', pageId],
    queryFn: () =>
      unwrap(fetchClient.GET('/api/v1/pages/{id}/revisions', { params: { path: { id: pageId } } })),
  })

export const revisionQuery = (pageId: string, revisionId: string) =>
  queryOptions({
    queryKey: ['dm', 'revision', pageId, revisionId],
    queryFn: () =>
      unwrap(
        fetchClient.GET('/api/v1/pages/{id}/revisions/{revisionId}', {
          params: { path: { id: pageId, revisionId } },
        }),
      ),
  })

/** After any content change, every viewer's cached content may be stale. */
export function contentChanged(queryClient: QueryClient): void {
  void queryClient.invalidateQueries({ queryKey: contentKeys.all })
  void queryClient.invalidateQueries({ queryKey: ['dm'] })
}

export function updatePage(id: string, body: UpdatePageRequest) {
  return unwrap(fetchClient.PATCH('/api/v1/pages/{id}', { params: { path: { id } }, body }))
}

/** The page URL (the slug is cosmetic; lookup is by id). */
export function pageHref(page: { id: string; slug: string }): {
  to: '/p/$pageId/{-$slug}'
  params: { pageId: string; slug: string }
} {
  return { to: '/p/$pageId/{-$slug}', params: { pageId: page.id, slug: page.slug } }
}
