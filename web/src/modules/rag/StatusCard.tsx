import type { UseQueryResult } from '@tanstack/react-query'
import { CircleCheck } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { Alert } from '@/components/ui/alert'

import type { RagStatus } from './api/client'
import { useRagErrorMessage } from './errors'

/**
 * Whether Sourcebooks can be used now: not set up, its service away or of another version than this
 * Loreforge works with (ADR-163), its index still loading, or ready (then with what the library holds, and whether the language model answers). The model is
 * the Assistant's (ADR-161): when Sourcebooks' model server doesn't have it yet, the card says so.
 */
export function StatusCard({ status }: { status: UseQueryResult<RagStatus> }) {
  const { t } = useTranslation('rag')
  const toMessage = useRagErrorMessage()

  if (status.isError) {
    return (
      <Alert tone="error">
        {t('status.loadFailed')} {toMessage(status.error)}
      </Alert>
    )
  }
  const data = status.data
  if (!data) return <Alert>{t('status.checking')}</Alert>
  if (!data.configured) return <Alert>{t('status.notConfigured')}</Alert>
  if (!data.reachable) return <Alert tone="error">{t('status.unreachable')}</Alert>
  if (data.outdated) return <Alert>{t('status.outdated')}</Alert>
  if (!data.ready) return <Alert>{t('status.indexLoading')}</Alert>

  const { stats, llm, ingest } = data
  const about = [
    llm.enabled && llm.model ? t('status.model', { model: llm.model }) : null,
    data.version ? t('status.version', { version: data.version }) : null,
  ].filter((part) => part !== null)
  return (
    <section
      aria-label={t('status.label')}
      className="flex flex-col gap-2 rounded-sm border border-verdigris/50 px-3 py-2.5 text-sm"
    >
      <p className="flex items-center gap-2 font-medium">
        <CircleCheck className="size-4 shrink-0 text-verdigris" aria-hidden />
        {t('status.ready')}
      </p>
      {stats ? (
        <p>
          {[
            t('status.entities', { count: stats.entities }),
            t('status.books', { count: stats.files }),
            t('status.passages', { count: stats.passages }),
          ].join(' · ')}
        </p>
      ) : null}
      {!llm.enabled ? (
        <p>{t('status.llmOff')}</p>
      ) : !llm.available ? (
        <p>{t('status.llmUnavailable')}</p>
      ) : llm.modelReady === false && llm.model ? (
        <p>{t('status.modelMissing', { model: llm.model })}</p>
      ) : null}
      {ingest.running ? <p>{t('status.reading')}</p> : null}
      {ingest.queued > 0 ? <p>{t('status.waiting', { count: ingest.queued })}</p> : null}
      {about.length > 0 ? <p className="text-xs text-muted">{about.join(' · ')}</p> : null}
    </section>
  )
}
