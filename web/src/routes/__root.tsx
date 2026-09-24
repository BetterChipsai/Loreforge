import type { QueryClient } from '@tanstack/react-query'
import { createRootRouteWithContext, Outlet, useRouter } from '@tanstack/react-router'
import { useEffect } from 'react'

import { AppShell } from '@/components/AppShell'
import { NotFound } from '@/components/NotFound'
import { RouteError } from '@/components/RouteError'

export interface RouterContext {
  queryClient: QueryClient
}

export const Route = createRootRouteWithContext<RouterContext>()({
  component: RootLayout,
  notFoundComponent: NotFound,
  errorComponent: RouteErrorInShell,
})

function RootLayout() {
  useFocusMainOnNavigation()
  return (
    <AppShell>
      <Outlet />
    </AppShell>
  )
}

function RouteErrorInShell(props: Parameters<typeof RouteError>[0]) {
  return (
    <AppShell>
      <RouteError {...props} />
    </AppShell>
  )
}

/**
 * After client-side navigation, move focus to the main landmark so keyboard and screen-reader
 * users start at the new page's content instead of wherever the old page left them.
 */
function useFocusMainOnNavigation() {
  const router = useRouter()
  useEffect(
    () =>
      router.subscribe('onResolved', (event) => {
        if (!event.fromLocation || !event.pathChanged || event.toLocation.hash) return
        document.getElementById('main')?.focus({ preventScroll: true })
      }),
    [router],
  )
}
