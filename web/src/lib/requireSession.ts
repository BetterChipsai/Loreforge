import { redirect } from '@tanstack/react-router'
import type { QueryClient } from '@tanstack/react-query'

import { meQueryOptions, setupStatusQueryOptions } from '@/api/session'

/**
 * Route guard for everything behind sign-in. Returns the signed-in user; without a session it
 * leads to first-run setup, or to the login page with the full address to come back to.
 */
export async function requireSession(queryClient: QueryClient, location: { href: string }) {
  const me = await queryClient.ensureQueryData(meQueryOptions)
  if (me) return { me }
  const setup = await queryClient.fetchQuery(setupStatusQueryOptions)
  if (setup.needsSetup) throw redirect({ to: '/setup' })
  throw redirect({ to: '/login', search: { redirect: location.href } })
}
