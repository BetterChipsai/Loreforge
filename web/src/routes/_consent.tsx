import { createFileRoute, Outlet } from '@tanstack/react-router'

import { AuthLayout } from '@/components/AuthLayout'
import { requireSession } from '@/lib/requireSession'

/**
 * Screens that need a signed-in person but no navigation: the consent screen of an app connection
 * (ADR-151). A bare frame, with no sidebar and no view-as switcher.
 */
export const Route = createFileRoute('/_consent')({
  beforeLoad: ({ context, location }) => requireSession(context.queryClient, location),
  component: () => (
    <AuthLayout>
      <Outlet />
    </AuthLayout>
  ),
})
