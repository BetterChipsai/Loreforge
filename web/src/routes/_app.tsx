import { createFileRoute, Outlet } from '@tanstack/react-router'

import { AppShell } from '@/components/AppShell'
import { requireSession } from '@/lib/requireSession'

/** Everything behind sign-in. Without a session: first-run setup, or the login page. */
export const Route = createFileRoute('/_app')({
  beforeLoad: ({ context, location }) => requireSession(context.queryClient, location),
  component: () => (
    <AppShell>
      <Outlet />
    </AppShell>
  ),
})
