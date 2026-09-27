import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { createFileRoute, redirect } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { contentChanged, tagsQuery } from '@/api/content'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { useErrorMessage } from '@/lib/errors'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

export const Route = createFileRoute('/_app/admin/tags')({
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: TagsPage,
})

/** Tags (SPEC §5.1): DM organization by default; each can be marked player-visible. */
function TagsPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('admin.tags.title'))
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const tags = useQuery({ ...tagsQuery, enabled: scope.isDm })
  const update = useMutation({
    mutationFn: ({ id, playerVisible }: { id: string; playerVisible: boolean }) =>
      unwrap(fetchClient.PATCH('/api/v1/tags/{id}', { params: { path: { id } }, body: { playerVisible } })),
    onSettled: () => contentChanged(queryClient),
  })

  return (
    <div className="flex max-w-3xl flex-col gap-6">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('admin.tags.title')}</h1>
      <p className="max-w-[68ch] text-muted">{t('admin.tags.intro')}</p>
      {tags.isError ? <Alert tone="error">{toMessage(tags.error).message}</Alert> : null}
      {update.error ? <Alert tone="error">{toMessage(update.error).message}</Alert> : null}
      {tags.data?.length === 0 ? <p className="text-muted">{t('admin.tags.empty')}</p> : null}
      <ul className="divide-y divide-line border-y border-line">
        {(tags.data ?? []).map((tag) => (
          <li key={tag.id} className="flex flex-wrap items-center justify-between gap-3 py-3">
            <div>
              <p className="font-medium">{tag.name}</p>
              <p className="text-sm text-muted">{t('admin.tags.pages', { count: tag.pages })}</p>
            </div>
            <label className="inline-flex items-center gap-2 text-sm">
              <input
                type="checkbox"
                className="size-4 accent-[var(--verdigris)]"
                checked={tag.playerVisible}
                disabled={update.isPending}
                onChange={(event) => update.mutate({ id: tag.id, playerVisible: event.target.checked })}
              />
              {t('admin.tags.playerVisible')}
            </label>
          </li>
        ))}
      </ul>
    </div>
  )
}
