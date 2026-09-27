import { createFileRoute, Outlet, redirect } from '@tanstack/react-router'

import { meQueryOptions, setupStatusQueryOptions } from '@/api/session'
import { AppShell } from '@/components/AppShell'

/** Everything behind sign-in. Without a session: first-run setup, or the login page. */
export const Route = createFileRoute('/_app')({
  beforeLoad: async ({ context, location }) => {
    const me = await context.queryClient.ensureQueryData(meQueryOptions)
    if (me) return { me }
    const setup = await context.queryClient.fetchQuery(setupStatusQueryOptions)
    if (setup.needsSetup) throw redirect({ to: '/setup' })
    throw redirect({ to: '/login', search: { redirect: location.href } })
  },
  component: () => (
    <AppShell>
      <Outlet />
    </AppShell>
  ),
})
