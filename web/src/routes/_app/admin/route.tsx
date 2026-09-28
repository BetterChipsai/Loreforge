import { createFileRoute, Outlet, redirect } from '@tanstack/react-router'

import { useViewerScope } from '@/api/viewer'
import { ViewingAsNotice } from '@/components/ViewingAsNotice'

/** The admin screens: DMs only, and read-only (so not shown) while viewing as a player. */
export const Route = createFileRoute('/_app/admin')({
  beforeLoad: ({ context, location }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
    if (location.pathname.replace(/\/$/, '') === '/admin') throw redirect({ to: '/admin/players' })
  },
  component: AdminLayout,
})

function AdminLayout() {
  const scope = useViewerScope()
  return scope.viewingAs ? <ViewingAsNotice /> : <Outlet />
}
