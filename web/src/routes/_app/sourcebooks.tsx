import { RagPage, ragEnabled } from '@rag-module'
import { createFileRoute, notFound, redirect } from '@tanstack/react-router'

import { useViewerScope } from '@/api/viewer'
import { ViewingAsNotice } from '@/components/ViewingAsNotice'

/**
 * Sourcebooks, the optional DM-only rulebook library. Only in builds with the module
 * (`LOREFORGE_FEATURES=rag`); elsewhere the page doesn't exist. Not shown while viewing as a
 * player: the server never gives that view the library.
 */
export const Route = createFileRoute('/_app/sourcebooks')({
  beforeLoad: ({ context }) => {
    if (!ragEnabled) throw notFound()
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: SourcebooksRoute,
})

function SourcebooksRoute() {
  const scope = useViewerScope()
  return scope.viewingAs ? <ViewingAsNotice /> : <RagPage />
}
