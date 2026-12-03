import { createRouter } from '@tanstack/react-router'

import { RouteError } from '../components/RouteError'
import { routeTree } from '../routeTree.gen'
import { parseSearch, stringifySearch } from '../lib/searchCodec'
import { queryClient } from './queryClient'

export const router = createRouter({
  routeTree,
  context: { queryClient },
  defaultErrorComponent: RouteError,
  defaultPreload: 'intent',
  scrollRestoration: true,
  // Search values keep the exact text they came with (see searchCodec).
  parseSearch,
  stringifySearch,
})

declare module '@tanstack/react-router' {
  interface Register {
    router: typeof router
  }
}
