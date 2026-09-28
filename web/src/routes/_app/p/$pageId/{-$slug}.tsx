import { useQuery } from '@tanstack/react-query'
import { createFileRoute, useRouter } from '@tanstack/react-router'
import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'

import { ApiRequestError } from '@/api/client'
import { pageQuery } from '@/api/content'
import { useViewerScope } from '@/api/viewer'
import { NotFound } from '@/components/NotFound'
import { PageDisplay } from '@/components/page/PageDisplay'
import { Alert } from '@/components/ui/alert'
import { setCurrentUniverse } from '@/lib/currentUniverse'
import { useErrorMessage } from '@/lib/errors'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

/** A page: `/p/{id}/{slug}` (SPEC §5.1; the slug is cosmetic, lookup is by id). */
export const Route = createFileRoute('/_app/p/$pageId/{-$slug}')({
  component: PageRoute,
})

function PageRoute() {
  const { t } = useTranslation()
  const { pageId, slug } = Route.useParams()
  const scope = useViewerScope()
  const router = useRouter()
  const toMessage = useErrorMessage()
  const page = useQuery(pageQuery(scope, pageId))
  useDocumentTitle(page.data?.title)

  const universeId = page.data?.universe.id
  const canonical = page.data?.slug
  useEffect(() => {
    if (universeId) setCurrentUniverse(universeId)
  }, [universeId])
  useEffect(() => {
    if (canonical && slug !== canonical) {
      void router.navigate({
        to: '/p/$pageId/{-$slug}',
        params: { pageId, slug: canonical },
        replace: true,
      })
    }
  }, [canonical, slug, pageId, router])

  if (page.isPending) {
    return (
      <p role="status" className="text-muted">
        {t('common.loading')}
      </p>
    )
  }
  // A failed background refetch keeps showing what was loaded.
  if (page.isLoadingError) {
    // Hidden and missing pages look the same (INV-4).
    if (page.error instanceof ApiRequestError && page.error.status === 404) return <NotFound />
    return <Alert tone="error">{toMessage(page.error).message}</Alert>
  }
  return <PageDisplay page={page.data} scope={scope} />
}
