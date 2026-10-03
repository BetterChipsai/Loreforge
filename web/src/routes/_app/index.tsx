import { createFileRoute } from '@tanstack/react-router'

import { useViewerScope } from '@/api/viewer'
import { HomePage } from '@/components/home/HomePage'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

export const Route = createFileRoute('/_app/')({
  component: HomeRoute,
})

/** The home screen (SPEC §7): the player's feed, or the DM's dashboard. */
function HomeRoute() {
  useDocumentTitle()
  const scope = useViewerScope()
  return <HomePage scope={scope} />
}
