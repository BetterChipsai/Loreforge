import type { QueryClient } from '@tanstack/react-query'
import { createRootRouteWithContext, Outlet, useRouter } from '@tanstack/react-router'
import { useEffect } from 'react'

import { AuthLayout } from '@/components/AuthLayout'
import { NotFound } from '@/components/NotFound'
import { RouteError } from '@/components/RouteError'

export interface RouterContext {
  queryClient: QueryClient
}

export const Route = createRootRouteWithContext<RouterContext>()({
  component: RootLayout,
  notFoundComponent: () => (
    <AuthLayout>
      <NotFound />
    </AuthLayout>
  ),
  errorComponent: (props) => (
    <AuthLayout>
      <RouteError {...props} />
    </AuthLayout>
  ),
})

function RootLayout() {
  useFocusMainOnNavigation()
  return <Outlet />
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
