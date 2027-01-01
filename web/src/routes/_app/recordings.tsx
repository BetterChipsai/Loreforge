import { createFileRoute, redirect } from '@tanstack/react-router'

import { useViewerScope } from '@/api/viewer'
import { RecordingsPage } from '@/components/recorder/RecordingsPage'
import { ViewingAsNotice } from '@/components/ViewingAsNotice'

/**
 * What the Discord recorder recorded (ADR-165). DMs only, and not while viewing as a player: the
 * server gives that view no recordings.
 */
export const Route = createFileRoute('/_app/recordings')({
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: RecordingsRoute,
})

function RecordingsRoute() {
  const scope = useViewerScope()
  return scope.viewingAs ? <ViewingAsNotice /> : <RecordingsPage />
}
