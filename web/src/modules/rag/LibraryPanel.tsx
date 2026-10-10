import { useQuery, useQueryClient } from '@tanstack/react-query'
import { CircleAlert, Download } from 'lucide-react'
import { type ReactNode, useEffect, useId } from 'react'
import { useTranslation } from 'react-i18next'

import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import { useBytes } from '@/lib/bytes'
import { useDateTime } from '@/lib/format'

import {
  FOUNDRY_LIBRARY_URL,
  type RagJob,
  ragJobQuery,
  ragJobsQuery,
  ragKeys,
  type RagStatus,
} from './api/client'
import { useRagErrorMessage, useUploadErrorMessage } from './errors'
import { bookTitle, useKindLabel } from './format'
import { type UploadItem, type UploadProblem, useUploads } from './useUploads'

/** Library: what it holds, the export for Foundry VTT, and adding books. */
export function LibraryPanel({ status }: { status: RagStatus }) {
  const { t } = useTranslation('rag')
  const headingId = useId()
  return (
    <section aria-labelledby={headingId} className="flex flex-col gap-6">
      <h2 id={headingId} className="font-serif text-xl font-semibold">
        {t('library.title')}
      </h2>
      {status.stats ? <Stats stats={status.stats} /> : <p className="text-sm text-muted">{t('notReady')}</p>}
      <Part title={t('library.foundryTitle')}>
        <p className="max-w-[68ch]">{t('library.foundryBody')}</p>
        {status.ready ? (
          <>
            <Button asChild>
              <a href={FOUNDRY_LIBRARY_URL} download>
                <Download aria-hidden />
                {t('library.foundry')}
              </a>
            </Button>
            <p className="text-sm text-muted">{t('library.foundryWait')}</p>
          </>
        ) : (
          <p className="text-sm text-muted">{t('notReady')}</p>
        )}
      </Part>
      <Part title={t('library.uploadTitle')}>
        <p className="max-w-[68ch]">{t('library.uploadBody', { size: status.maxUploadMb })}</p>
        <Uploader maxUploadMb={status.maxUploadMb} />
      </Part>
      <Part title={t('library.jobsTitle')}>
        <Jobs />
      </Part>
    </section>
  )
}

function Part({ title, children }: { title: string; children: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="flex flex-col items-start gap-3 border-t border-line pt-4">
      <h3 id={id} className="font-serif text-lg font-semibold">
        {title}
      </h3>
      {children}
    </section>
  )
}

function Stats({ stats }: { stats: NonNullable<RagStatus['stats']> }) {
  const { t } = useTranslation('rag')
  const kindLabel = useKindLabel()
  const kinds = Object.entries(stats.byKind).sort(([a], [b]) => a.localeCompare(b))
  return (
    <section aria-label={t('library.stats')} className="flex w-full flex-col gap-3">
      <dl className="grid w-full grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-4">
        <Stat label={t('library.entries')} value={stats.entities} />
        <Stat label={t('library.books')} value={stats.files} />
        <Stat label={t('library.passages')} value={stats.passages} />
        <Stat label={t('library.needsReview')} value={stats.needsReview} />
      </dl>
      {kinds.length > 0 ? (
        <div className="flex flex-col gap-1">
          <h3 className="text-sm font-medium text-muted">{t('library.byKind')}</h3>
          <ul className="flex flex-wrap gap-1.5">
            {kinds.map(([kind, count]) => (
              <li key={kind}>
                <Badge tone="muted">{t('library.kindCount', { kind: kindLabel(kind), number: count })}</Badge>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
    </section>
  )
}

function Stat({ label, value }: { label: string; value: number }) {
  const { i18n } = useTranslation()
  return (
    <div className="flex flex-col">
      <dt className="text-sm text-muted">{label}</dt>
      <dd className="font-mono text-lg">
        {new Intl.NumberFormat(i18n.resolvedLanguage ?? 'en').format(value)}
      </dd>
    </div>
  )
}

function Uploader({ maxUploadMb }: { maxUploadMb: number }) {
  const { t } = useTranslation('rag')
  const uploads = useUploads(maxUploadMb)
  return (
    <div className="flex w-full flex-col gap-3">
      <Field label={t('library.choose')}>
        <input
          type="file"
          accept="application/pdf"
          multiple
          className="block w-full text-sm text-muted file:mr-3 file:h-10 file:cursor-pointer file:rounded-sm file:border file:border-control-border file:bg-surface file:px-4 file:text-sm file:font-medium file:text-ink hover:file:bg-bg"
          onChange={(event) => {
            uploads.add([...(event.target.files ?? [])])
            // The same file can be chosen again (after renaming it elsewhere, say).
            event.target.value = ''
          }}
        />
      </Field>
      {uploads.items.length > 0 ? (
        <div className="flex w-full flex-col gap-1">
          <h4 className="text-sm font-medium">{t('library.uploads')}</h4>
          <ul className="flex flex-col divide-y divide-line border-y border-line">
            {uploads.items.map((item) => (
              <UploadRow
                key={item.key}
                item={item}
                maxUploadMb={maxUploadMb}
                onAbort={() => uploads.abort(item.key)}
              />
            ))}
          </ul>
        </div>
      ) : null}
    </div>
  )
}

function UploadRow({
  item,
  maxUploadMb,
  onAbort,
}: {
  item: UploadItem
  maxUploadMb: number
  onAbort: () => void
}) {
  const { t } = useTranslation('rag')
  const bytes = useBytes()
  const nameId = useId()
  const percent = item.total > 0 ? Math.min(100, Math.floor((item.loaded / item.total) * 100)) : 0
  return (
    <li className="flex flex-col gap-1.5 py-2">
      <div className="flex flex-wrap items-baseline justify-between gap-x-3">
        <span id={nameId} className="font-medium break-all">
          {item.name}
        </span>
        <span className="text-sm text-muted">{bytes(item.size)}</span>
      </div>
      {item.state === 'waiting' ? (
        <div className="flex items-center gap-3">
          <span className="text-sm text-muted">{t('upload.waiting')}</span>
          <Button size="sm" aria-describedby={nameId} onClick={onAbort}>
            {t('upload.abort')}
          </Button>
        </div>
      ) : null}
      {item.state === 'checking' ? <span className="text-sm text-muted">{t('upload.checking')}</span> : null}
      {item.state === 'uploading' ? (
        <div className="flex flex-wrap items-center gap-3">
          <progress
            value={item.loaded}
            max={item.total || item.size || 1}
            aria-label={t('upload.progress', { name: item.name })}
            className="h-2 min-w-40 flex-1 accent-verdigris"
          />
          <span className="text-sm tabular-nums">{t('upload.uploading', { percent })}</span>
          <Button size="sm" aria-describedby={nameId} onClick={onAbort}>
            {t('upload.abort')}
          </Button>
        </div>
      ) : null}
      {item.state === 'reading' && item.jobId ? <JobLine jobId={item.jobId} /> : null}
      {(item.state === 'refused' || item.state === 'failed') && item.problem ? (
        <Problem problem={item.problem} maxUploadMb={maxUploadMb} />
      ) : null}
      {item.state === 'aborted' ? <span className="text-sm text-muted">{t('upload.aborted')}</span> : null}
    </li>
  )
}

function Problem({ problem, maxUploadMb }: { problem: UploadProblem; maxUploadMb: number }) {
  const { t } = useTranslation('rag')
  const toMessage = useUploadErrorMessage()
  const message =
    problem.kind === 'notPdf'
      ? t('upload.notPdf')
      : problem.kind === 'tooSmall'
        ? t('upload.tooSmall')
        : problem.kind === 'tooLarge'
          ? t('upload.tooLarge', { size: maxUploadMb })
          : toMessage(problem.error)
  return (
    <p className="flex items-start gap-1.5 text-sm text-wax">
      <CircleAlert className="mt-0.5 size-4 shrink-0" aria-hidden />
      {message}
    </p>
  )
}

/** An uploaded book while the service reads it (polled until it is done). */
function JobLine({ jobId }: { jobId: string }) {
  const { t } = useTranslation('rag')
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const job = useQuery(ragJobQuery(scope, jobId))
  const status = job.data?.status

  // Once read, the library's numbers and the list of books change.
  useEffect(() => {
    if (status === 'done' || status === 'error') {
      void queryClient.invalidateQueries({ queryKey: ragKeys.jobs(scope) })
      void queryClient.invalidateQueries({ queryKey: ragKeys.status(scope) })
    }
  }, [status, queryClient, scope])

  if (job.isError) return <span className="text-sm text-muted">{t('job.gone')}</span>
  if (!job.data) return <span className="text-sm text-muted">{t('upload.uploaded')}</span>
  return <JobState job={job.data} live />
}

function JobState({ job, live = false }: { job: RagJob; live?: boolean }) {
  const { t } = useTranslation('rag')
  // The service found the book to be a copy of one it has, and added nothing of it.
  const duplicateOf = job.duplicateOf
  return (
    <div role={live ? 'status' : undefined} className="flex flex-col gap-1 text-sm">
      <span className="flex flex-wrap items-center gap-2">
        {duplicateOf ? (
          <>
            <Badge tone="neutral">{t('job.status.duplicate')}</Badge>
            <span>{t('job.duplicate', { title: bookTitle(duplicateOf) })}</span>
          </>
        ) : (
          <>
            <Badge tone={job.status === 'done' ? 'strong' : 'neutral'}>{t(`job.status.${job.status}`)}</Badge>
            {job.entities != null ? <span>{t('job.entities', { count: job.entities })}</span> : null}
          </>
        )}
      </span>
      {job.error ? (
        <span className="flex items-start gap-1.5 text-wax">
          <CircleAlert className="mt-0.5 size-4 shrink-0" aria-hidden />
          {job.error}
        </span>
      ) : null}
    </div>
  )
}

/** The latest books added (on the server, so the list survives reloads), newest first. */
function Jobs() {
  const { t } = useTranslation('rag')
  const scope = useViewerScope()
  const toMessage = useRagErrorMessage()
  const dateTime = useDateTime()
  const jobs = useQuery(ragJobsQuery(scope))
  if (jobs.isError) {
    return (
      <Alert tone="error">
        {t('library.jobsFailed')} {toMessage(jobs.error)}
      </Alert>
    )
  }
  if (!jobs.data) return <p className="text-sm text-muted">{t('status.checking')}</p>
  if (jobs.data.length === 0) return <p className="text-sm text-muted">{t('library.noJobs')}</p>
  return (
    <ul className="flex w-full flex-col divide-y divide-line border-y border-line">
      {jobs.data.map((job) => (
        <li key={job.id} className="flex flex-col gap-1 py-2">
          <span className="font-medium break-all">{job.files.join(', ')}</span>
          <JobState job={job} />
          <span className="text-xs text-muted">
            {t('job.added', { time: dateTime(job.createdAt) })}
            {job.finishedAt ? ` · ${t('job.finished', { time: dateTime(job.finishedAt) })}` : null}
          </span>
        </li>
      ))}
    </ul>
  )
}
