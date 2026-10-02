import { fetchClient, unwrap } from '@/api/client'
import type { components } from '@/api/schema.gen'

export type CreatePageRequest = components['schemas']['CreatePageRequest']

/**
 * Creates a page, as "New page" does: without an audience, so it is DM-only until published
 * (INV-6). The map editor uses it for "Create page from pin" and for mentions in descriptions.
 */
export function createPage(body: CreatePageRequest) {
  return unwrap(fetchClient.POST('/api/v1/pages', { body }))
}
