import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { type RefObject, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { contentChanged, type PageView, revisionQuery, revisionsQuery } from '@/api/content'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent } from '@/components/ui/dialog'
import { cn } from '@/lib/cn'
import { useErrorMessage } from '@/lib/errors'
import { useDateTime } from '@/lib/format'

/**
 * Revisions (SPEC §5.1, ADR-025): the DM picks one, sees what restoring it would change, and
 * restores title, summary, body and tags. If that would show hidden content to players, they
 * must confirm it explicitly.
 */
export function RevisionsDialog({
  page,
  onClose,
  returnFocusTo,
}: {
  page: PageView
  onClose: () => void
  returnFocusTo: RefObject<HTMLElement | null>
}) {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const formatDate = useDateTime()
  const list = useQuery(revisionsQuery(page.id))
  const [selected, setSelected] = useState<string | null>(null)
  const [confirmWidening, setConfirmWidening] = useState(false)
  const detail = useQuery({ ...revisionQuery(page.id, selected ?? ''), enabled: Boolean(selected) })

  const restore = useMutation({
    mutationFn: () =>
      unwrap(
        fetchClient.POST('/api/v1/pages/{id}/revisions/{revisionId}/restore', {
          params: { path: { id: page.id, revisionId: selected ?? '' } },
          body: { version: page.dm?.version ?? 0, confirmWidening },
        }),
      ),
    onSuccess: () => {
      contentChanged(queryClient)
      onClose()
    },
  })

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent title={t('revisions.title', { title: page.title })} returnFocusTo={returnFocusTo}>
        <div className="flex max-h-[70vh] flex-col gap-4 overflow-y-auto">
          {list.isError ? <Alert tone="error">{toMessage(list.error).message}</Alert> : null}
          <ul className="flex flex-col gap-1" aria-label={t('revisions.list')}>
            {(list.data ?? []).map((revision) => (
              <li key={revision.id}>
                <button
                  type="button"
                  aria-pressed={selected === revision.id}
                  className={cn(
                    'w-full rounded-sm px-2 py-1.5 text-left text-sm hover:bg-ink/6',
                    selected === revision.id && 'bg-ink/8 font-medium',
                  )}
                  onClick={() => {
                    setSelected(revision.id)
                    setConfirmWidening(false)
                    restore.reset()
                  }}
                >
                  {formatDate(revision.updatedAt)}
                  {revision.author ? <span className="text-muted"> · {revision.author}</span> : null}
                  {revision.viaTokenName ? (
                    <span className="text-muted">
                      {' '}
                      · {t('revisions.viaToken', { name: revision.viaTokenName })}
                    </span>
                  ) : null}
                  <span className="block truncate text-muted">{revision.title}</span>
                </button>
              </li>
            ))}
          </ul>
          {detail.data ? (
            <section
              aria-labelledby="revision-changes"
              className="flex flex-col gap-3 border-t border-line pt-3"
            >
              <h3 id="revision-changes" className="text-sm font-medium">
                {t('revisions.changes')}
              </h3>
              <ol className="max-h-72 overflow-y-auto rounded-sm border border-line font-mono text-xs">
                {detail.data.changes
                  .filter((line) => line.kind !== 'unchanged' || line.text.startsWith('# '))
                  .map((line, index) => (
                    <li
                      key={index}
                      className={cn(
                        'px-2 py-0.5 whitespace-pre-wrap',
                        line.kind === 'added' && 'bg-verdigris/10',
                        line.kind === 'removed' && 'bg-wax-tint text-muted line-through',
                      )}
                    >
                      <span className="sr-only">{t(`revisions.${line.kind}`)}</span>
                      <span aria-hidden>
                        {line.kind === 'added' ? '+ ' : line.kind === 'removed' ? '− ' : '  '}
                      </span>
                      {line.text}
                    </li>
                  ))}
              </ol>
              {detail.data.widensAudience ? (
                <label className="flex items-start gap-2 text-sm text-wax">
                  <input
                    type="checkbox"
                    className="mt-0.5 size-4 accent-[var(--wax)]"
                    checked={confirmWidening}
                    onChange={(event) => setConfirmWidening(event.target.checked)}
                  />
                  {t('revisions.confirmWidening')}
                </label>
              ) : null}
              {restore.error ? <Alert tone="error">{toMessage(restore.error).message}</Alert> : null}
              <div className="flex justify-end">
                <Button
                  variant="primary"
                  disabled={restore.isPending || (detail.data.widensAudience && !confirmWidening)}
                  onClick={() => restore.mutate()}
                >
                  {t('revisions.restore')}
                </Button>
              </div>
            </section>
          ) : null}
        </div>
      </DialogContent>
    </Dialog>
  )
}
