import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { createFileRoute, redirect } from '@tanstack/react-router'
import { useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { contentChanged, type TrashedPage, trashQuery } from '@/api/content'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { useErrorMessage } from '@/lib/errors'
import { useDateTime } from '@/lib/format'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

export const Route = createFileRoute('/_app/admin/trash')({
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: TrashPage,
})

/** The trash (SPEC §5.1): trashed pages are hidden from everyone and purged after 30 days. */
function TrashPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('admin.trash.title'))
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const formatDate = useDateTime()
  const trash = useQuery({ ...trashQuery, enabled: scope.isDm })
  const [purging, setPurging] = useState<TrashedPage | null>(null)
  const opener = useRef<HTMLElement | null>(null)
  const heading = useRef<HTMLHeadingElement>(null)

  const restore = useMutation({
    mutationFn: (id: string) =>
      unwrap(fetchClient.POST('/api/v1/trash/{id}/restore', { params: { path: { id } } })),
    onSuccess: () => {
      contentChanged(queryClient)
      heading.current?.focus()
    },
  })
  const purge = useMutation({
    mutationFn: (id: string) =>
      unwrap(fetchClient.DELETE('/api/v1/trash/{id}', { params: { path: { id } } })),
    onSuccess: () => {
      contentChanged(queryClient)
      setPurging(null)
      heading.current?.focus()
    },
  })

  return (
    <div className="flex max-w-3xl flex-col gap-6">
      <h1
        ref={heading}
        tabIndex={-1}
        className="font-serif text-2xl font-semibold focus:outline-none md:text-3xl"
      >
        {t('admin.trash.title')}
      </h1>
      <p className="max-w-[68ch] text-muted">{t('admin.trash.intro')}</p>
      {trash.isError ? <Alert tone="error">{toMessage(trash.error).message}</Alert> : null}
      {restore.error ? <Alert tone="error">{toMessage(restore.error).message}</Alert> : null}
      {trash.data?.length === 0 ? <p className="text-muted">{t('admin.trash.empty')}</p> : null}
      <ul className="divide-y divide-line border-y border-line">
        {(trash.data ?? []).map((page) => (
          <li key={page.id} className="flex flex-wrap items-center justify-between gap-3 py-3">
            <div className="min-w-0">
              <p className="font-medium">{page.title}</p>
              <p className="text-sm text-muted">
                {t('admin.trash.meta', {
                  universe: page.universe.name,
                  deleted: formatDate(page.deletedAt),
                  purge: formatDate(page.purgeAt),
                })}
              </p>
            </div>
            <div className="flex gap-2">
              <Button
                variant="secondary"
                size="sm"
                disabled={restore.isPending}
                onClick={() => restore.mutate(page.id)}
              >
                {t('admin.trash.restore')}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                onClick={(event) => {
                  opener.current = event.currentTarget
                  purge.reset()
                  setPurging(page)
                }}
              >
                {t('admin.trash.purge')}
              </Button>
            </div>
          </li>
        ))}
      </ul>
      <ConfirmDialog
        open={purging !== null}
        onOpenChange={(open) => !open && setPurging(null)}
        title={t('admin.trash.purgeTitle', { title: purging?.title ?? '' })}
        description={t('admin.trash.purgeBody')}
        confirmLabel={t('admin.trash.purge')}
        pending={purge.isPending}
        error={purge.error ? toMessage(purge.error).message : undefined}
        returnFocusTo={opener}
        onConfirm={() => purging && purge.mutate(purging.id)}
      />
    </div>
  )
}
