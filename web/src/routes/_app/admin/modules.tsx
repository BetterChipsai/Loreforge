import { createFileRoute, redirect } from '@tanstack/react-router'

import { ModulesPage } from '@/components/admin/ModulesPage'

export const Route = createFileRoute('/_app/admin/modules')({
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: ModulesPage,
})
