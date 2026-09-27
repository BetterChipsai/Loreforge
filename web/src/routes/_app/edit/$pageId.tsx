import { useQuery, useQueryClient } from '@tanstack/react-query'
import { createFileRoute, redirect } from '@tanstack/react-router'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { ApiRequestError } from '@/api/client'
import { contentKeys, pageQuery } from '@/api/content'
import { setViewAs, useViewerScope } from '@/api/viewer'
import { NotFound } from '@/components/NotFound'
import { PageEditor } from '@/components/page/PageEditor'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { useErrorMessage } from '@/lib/errors'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

/** The page editor (DM only; a convenience check, the server enforces it). */
export const Route = createFileRoute('/_app/edit/$pageId')({
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: EditRoute,
})

function EditRoute() {
  const { t } = useTranslation()
  const { pageId } = Route.useParams()
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const [generation, setGeneration] = useState(0)
  const page = useQuery({ ...pageQuery(scope, pageId), enabled: scope.isDm, refetchOnWindowFocus: false })
  useDocumentTitle(page.data ? t('editor.documentTitle', { title: page.data.title }) : undefined)

  if (!scope.isDm) {
    return (
      <div className="flex max-w-xl flex-col gap-4">
        <Alert>{t('editor.viewingAs')}</Alert>
        <div>
          <Button variant="secondary" onClick={() => setViewAs(null)}>
            {t('viewAs.stop')}
          </Button>
        </div>
      </div>
    )
  }
  if (page.isPending) {
    return (
      <p role="status" className="text-muted">
        {t('common.loading')}
      </p>
    )
  }
  if (page.isError) {
    if (page.error instanceof ApiRequestError && page.error.status === 404) return <NotFound />
    return <Alert tone="error">{toMessage(page.error).message}</Alert>
  }

  const reload = () => {
    void queryClient
      .invalidateQueries({ queryKey: contentKeys.page(scope, pageId) })
      .then(() => setGeneration((n) => n + 1))
  }

  return <PageEditor key={`${pageId}:${generation}`} initial={page.data} scope={scope} onReload={reload} />
}
