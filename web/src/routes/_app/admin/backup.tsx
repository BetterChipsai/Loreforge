import { createFileRoute, redirect } from '@tanstack/react-router'

import { BackupPage } from '@/components/admin/BackupPage'

export const Route = createFileRoute('/_app/admin/backup')({
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: BackupPage,
})
