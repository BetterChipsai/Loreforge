import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { CirclePlus } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { transcriptsQuery, useCreateTranscript } from '@/api/transcripts'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { useErrorMessage } from '@/lib/errors'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

import { ModuleNotice } from './ModuleNotice'
import { clock } from './text'
import { TranscriptForm } from './TranscriptForm'
import { useStatusText } from './useStatusText'

/** Every transcript, and the form for a new one (`creating`, for the session log `page`). */
export function TranscriptList({
  creating,
  page,
  onCreate,
  onCancel,
  onCreated,
}: {
  creating: boolean
  page?: string | undefined
  onCreate: () => void
  onCancel: () => void
  onCreated: (id: string) => void
}) {
  const { t, i18n } = useTranslation('transcripts')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const statusText = useStatusText()
  useDocumentTitle(t('title'))
  const all = useQuery(transcriptsQuery(scope))
  const create = useCreateTranscript(scope)
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage ?? 'en', { dateStyle: 'medium' })

  return (
    <div className="flex max-w-3xl flex-col gap-6">
      <div className="flex flex-col gap-2">
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('title')}</h1>
        <p className="max-w-[68ch] text-muted">{t('intro')}</p>
      </div>
      {all.isError ? <Alert tone="error">{toMessage(all.error).message}</Alert> : null}
      {all.isPending ? <p className="text-muted">{t('loading')}</p> : null}
      {all.data ? <ModuleNotice module={all.data.module} /> : null}
      {creating ? (
        <section aria-labelledby="new-transcript" className="flex max-w-xl flex-col gap-3">
          <h2 id="new-transcript" className="font-serif text-xl font-semibold">
            {t('form.newTitle')}
          </h2>
          <TranscriptForm
            page={page}
            onSubmit={({ title, pageId, language }) =>
              create.mutate({ title, pageId, language }, { onSuccess: ({ id }) => onCreated(id) })
            }
            onCancel={onCancel}
            pending={create.isPending}
            error={create.error}
          />
        </section>
      ) : all.data?.module.state === 'ready' ? (
        <div>
          <Button variant="primary" onClick={onCreate}>
            <CirclePlus aria-hidden />
            {t('list.new')}
          </Button>
        </div>
      ) : null}
      {all.data?.transcripts.length === 0 ? <p className="text-muted">{t('list.empty')}</p> : null}
      {all.data && all.data.transcripts.length > 0 ? (
        <ul aria-label={t('list.label')} className="divide-y divide-line border-y border-line">
          {all.data.transcripts.map((transcript) => (
            <li key={transcript.id} className="py-3">
              <Link
                to="/transcripts"
                search={{ t: transcript.id }}
                className="font-medium break-words hover:text-verdigris hover:underline"
              >
                {transcript.title}
              </Link>
              <p className="text-sm text-muted">
                {[
                  date.format(new Date(transcript.createdAt)),
                  transcript.durationMs ? clock(transcript.durationMs) : null,
                  statusText(transcript),
                ]
                  .filter(Boolean)
                  .join(' · ')}
              </p>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  )
}
