import { hashKey, type QueryClient } from '@tanstack/react-query'

import { type Me, meQueryOptions } from '@/api/session'

/**
 * Watches the fetched identity (`me`). A refetch that finds no session, or a different account
 * (signed in from another tab), must not leave data cached for the previous identity on screen.
 *
 * Only fetched results count: `startSession`/`endSession` write `me` directly (a manual update),
 * and the code that calls them handles navigation itself.
 */
export function watchIdentity(
  queryClient: QueryClient,
  handlers: { onSignedOut: () => void; onSwitched: (me: Me) => void },
): () => void {
  const meHash = hashKey(meQueryOptions.queryKey)
  let known: string | null | undefined = queryClient.getQueryData<Me | null>(meQueryOptions.queryKey)?.id

  return queryClient.getQueryCache().subscribe((event) => {
    if (event.type !== 'updated' || event.query.queryHash !== meHash || event.action.type !== 'success') {
      return
    }
    const me = event.query.state.data as Me | null | undefined
    const previous = known
    known = me?.id ?? null
    if (event.action.manual || !previous) return
    if (!me) handlers.onSignedOut()
    else if (me.id !== previous) handlers.onSwitched(me)
  })
}
