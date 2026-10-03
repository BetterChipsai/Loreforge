import { queryOptions } from '@tanstack/react-query'

import { fetchClient, unwrap } from '@/api/client'
import type { components } from '@/api/schema.gen'
import type { ViewerScope } from '@/api/viewer'

export type HomeView = components['schemas']['HomeView']
export type FeedView = components['schemas']['FeedView']
export type FeedItem = components['schemas']['FeedItemView']
export type Recap = components['schemas']['RecapView']
export type DashboardView = components['schemas']['DashboardView']
export type DashboardItem = components['schemas']['DashboardItemView']

/**
 * The home screen (SPEC §7) for one viewer. The key starts with `['v', viewer]` like every content
 * query, so a DM viewing as a player never sees a cached answer for someone else, and
 * `contentChanged` refreshes it after any edit.
 */
export const homeKey = (viewer: ViewerScope) => ['v', viewer.key, 'home'] as const

export const homeQuery = (viewer: ViewerScope) =>
  queryOptions({
    queryKey: homeKey(viewer),
    queryFn: ({ signal }) => unwrap(fetchClient.GET('/api/v1/home', { headers: viewer.headers, signal })),
  })

/**
 * "Mark all read": "New for you" starts over from now. The server rejects it while a DM views as
 * a player (the headers say so), so the screen never offers it then.
 */
export async function markFeedRead(viewer: ViewerScope): Promise<void> {
  await unwrap(fetchClient.POST('/api/v1/home/read', { headers: viewer.headers }))
}
