import { createFileRoute, redirect } from '@tanstack/react-router'

import { UpdatesPage } from '@/components/admin/UpdatesPage'

export const Route = createFileRoute('/_app/admin/updates')({
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: UpdatesPage,
})
