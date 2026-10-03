import { createFileRoute, redirect } from '@tanstack/react-router'

import { SettingsPage } from '@/components/admin/SettingsPage'

export const Route = createFileRoute('/_app/admin/settings')({
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: SettingsPage,
})
