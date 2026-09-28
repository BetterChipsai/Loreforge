import { queryOptions } from '@tanstack/react-query'

import { fetchClient, unwrap } from './client'
import { contentKeys } from './content'
import type { components } from './schema.gen'
import type { ViewerScope } from './viewer'

export type RelationView = components['schemas']['RelationView']
export type RelationNotes = components['schemas']['RelationNotes']
export type CreateRelationRequest = components['schemas']['CreateRelationRequest']
export type UpdateRelationRequest = components['schemas']['UpdateRelationRequest']
export type PageListItem = components['schemas']['PageListItemView']
export type ListPagesQuery = NonNullable<
  NonNullable<import('./schema.gen').operations['listPages']['parameters']['query']>
>

export function createRelation(body: CreateRelationRequest) {
  return unwrap(fetchClient.POST('/api/v1/relations', { body }))
}

/** Relation writes never touch either page's version (ADR-078). */
export function updateRelation(id: string, body: UpdateRelationRequest) {
  return unwrap(fetchClient.PATCH('/api/v1/relations/{id}', { params: { path: { id } }, body }))
}

export function deleteRelation(id: string) {
  return unwrap(fetchClient.DELETE('/api/v1/relations/{id}', { params: { path: { id } } }))
}

/** A universe's pages as the viewer may see them, filtered on what they may see (ADR-079). */
export const pageListQuery = (viewer: ViewerScope, universe: string, query: ListPagesQuery) =>
  queryOptions({
    queryKey: [...contentKeys.universe(viewer, universe), 'pages', query] as const,
    queryFn: () =>
      unwrap(
        fetchClient.GET('/api/v1/universes/{id}/pages', {
          params: { path: { id: universe }, query },
          headers: viewer.headers,
        }),
      ),
  })
