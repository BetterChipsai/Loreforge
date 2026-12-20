import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Check, ScanSearch, Square, Trash2, Undo2 } from 'lucide-react'
import { type FormEvent, useEffect, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { universesQuery } from '@/api/content'
import {
  type PlotHole,
  type PlotHoleCheck,
  type PlotHoleCheckSummary,
  type PlotHoleScope,
  plotHoleCheckQuery,
  plotHoleKeys,
  plotHolesQuery,
  useDeletePlotHoleCheck,
  useDismissPlotHole,
  useStartPlotHoleCheck,
  useStopPlotHoleCheck,
} from '@/api/plotHoles'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { currentLanguage } from '@/i18n'
import { cn } from '@/lib/cn'
import { useCurrentUniverse } from '@/lib/currentUniverse'
import { useErrorMessage } from '@/lib/errors'

import { AnswerParts } from './AnswerParts'
import { TargetLink } from './TargetLink'

/** The most pages one check reads (`MAX_PAGES_PER_CHECK` on the server). */
export const MAX_PAGES_PER_CHECK = 100

function useDate() {
  const { i18n } = useTranslation()
  const formatter = new Intl.DateTimeFormat(i18n.resolvedLanguage ?? 'en', {
    dateStyle: 'medium',
    timeStyle: 'short',
  })
  return (ms: number) => formatter.format(new Date(ms))
}

/**
 * The Plothole finder (ADR-162), on the Assistant page for a DM in their own view: start a check of
 * a universe, follow it while the model reads page after page, and go through what it found. The
 * check runs on the server, so the DM can leave and come back. `checkId` is the check to show;
 * without one it is the running check, or the latest.
 */
export function PlotHolePanel({
  checkId,
  onOpenCheck,
}: {
  checkId?: string | undefined
  onOpenCheck: (id: string | undefined) => void
}) {
  const { t } = useTranslation('assistant')
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const overview = useQuery(plotHolesQuery(scope))
  const universes = useQuery(universesQuery(scope))
  const shown = checkId ?? overview.data?.running ?? overview.data?.checks[0]?.id
  const check = useQuery({ ...plotHoleCheckQuery(scope, shown ?? ''), enabled: Boolean(shown) })
  const remove = useDeletePlotHoleCheck(scope)
  const [deleting, setDeleting] = useState<PlotHoleCheckSummary | null>(null)

  // The overview stops polling only once it hears the check ended.
  const ended = check.data && check.data.check.status !== 'running' ? check.data.check.id : null
  const stillRunning = overview.data?.running
  useEffect(() => {
    if (ended && stillRunning === ended)
      void queryClient.invalidateQueries({ queryKey: plotHoleKeys.overview(scope) })
  }, [ended, stillRunning, queryClient, scope])

  if (overview.isPending) return null
  if (overview.isError) return <Alert tone="error">{toMessage(overview.error).message}</Alert>
  const data = overview.data

  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-col gap-1">
        <h2 className="font-serif text-xl font-semibold">{t('plotHoles.title')}</h2>
        <p className="max-w-[68ch] text-muted">{t('plotHoles.intro')}</p>
      </div>

      {data.running ? null : (
        <StartForm
          universes={universes.data ?? []}
          available={data.available}
          cloud={data.cloud}
          onStarted={(id) => onOpenCheck(id)}
        />
      )}

      {shown && check.isError ? <Alert tone="error">{t('plotHoles.loadFailed')}</Alert> : null}
      {check.data ? <Report check={check.data} /> : null}

      {data.checks.length > 0 ? (
        <section aria-labelledby="plot-hole-checks" className="flex flex-col gap-2">
          <h3 id="plot-hole-checks" className="font-medium">
            {t('plotHoles.earlier')}
          </h3>
          <ul className="flex flex-col gap-1">
            {data.checks.map((item) => (
              <CheckRow
                key={item.id}
                item={item}
                current={item.id === shown}
                onOpen={() => onOpenCheck(item.id)}
                onDelete={() => setDeleting(item)}
              />
            ))}
          </ul>
        </section>
      ) : null}

      <ConfirmDialog
        open={deleting !== null}
        onOpenChange={(next) => {
          if (!next) {
            setDeleting(null)
            remove.reset()
          }
        }}
        title={t('plotHoles.deleteTitle')}
        description={t('plotHoles.deleteBody')}
        confirmLabel={t('plotHoles.deleteConfirm')}
        onConfirm={() => {
          if (!deleting) return
          const id = deleting.id
          remove.mutate(id, {
            onSuccess: () => {
              setDeleting(null)
              if (id === shown) onOpenCheck(undefined)
            },
          })
        }}
        pending={remove.isPending}
        error={remove.error ? toMessage(remove.error).message : undefined}
      />
    </div>
  )
}

function StartForm({
  universes,
  available,
  cloud,
  onStarted,
}: {
  universes: Array<{ id: string; name: string }>
  available: boolean
  cloud: boolean
  onStarted: (id: string) => void
}) {
  const { t } = useTranslation('assistant')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const ids = { universe: useId(), scope: useId() }
  const remembered = useCurrentUniverse()
  const [chosen, setChosen] = useState<string | null>(null)
  const [which, setWhich] = useState<PlotHoleScope>('changed')
  const start = useStartPlotHoleCheck(scope)
  const universe =
    universes.find((item) => item.id === chosen) ??
    universes.find((item) => item.id === remembered) ??
    universes[0]

  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (!universe || start.isPending) return
    start.mutate(
      { universeId: universe.id, scope: which, language: currentLanguage() },
      { onSuccess: (check) => onStarted(check.check.id) },
    )
  }

  return (
    <form onSubmit={submit} className="flex flex-col gap-3 rounded-sm border border-line p-3">
      {universes.length > 1 ? (
        <div className="flex flex-col gap-1">
          <label htmlFor={ids.universe} className="text-sm font-medium text-muted">
            {t('plotHoles.universe')}
          </label>
          <select
            id={ids.universe}
            className="h-10 max-w-xs rounded-sm border border-control-border bg-surface px-2 text-sm"
            value={universe?.id ?? ''}
            onChange={(event) => setChosen(event.target.value)}
          >
            {universes.map((item) => (
              <option key={item.id} value={item.id}>
                {item.name}
              </option>
            ))}
          </select>
        </div>
      ) : null}
      <fieldset className="flex flex-col gap-1">
        <legend className="mb-1 text-sm font-medium text-muted">{t('plotHoles.scope')}</legend>
        {(['changed', 'all'] as const).map((value) => (
          <label key={value} className="flex items-center gap-2 text-sm">
            <input
              type="radio"
              name={ids.scope}
              value={value}
              checked={which === value}
              onChange={() => setWhich(value)}
            />
            {value === 'changed'
              ? t('plotHoles.scopeChanged')
              : t('plotHoles.scopeAll', { count: MAX_PAGES_PER_CHECK })}
          </label>
        ))}
      </fieldset>
      {cloud ? <p className="max-w-[68ch] text-sm font-medium">{t('plotHoles.cloud')}</p> : null}
      <p className="max-w-[68ch] text-sm text-muted">{t('plotHoles.time')}</p>
      <div>
        <Button type="submit" variant="primary" disabled={!available || !universe || start.isPending}>
          <ScanSearch aria-hidden />
          {t('plotHoles.start')}
        </Button>
      </div>
      {!available ? <p className="text-sm text-muted">{t('plotHoles.unavailable')}</p> : null}
      {start.error ? <Alert tone="error">{toMessage(start.error).message}</Alert> : null}
    </form>
  )
}

/** What the shown check is doing or did, and its plot holes. */
function Report({ check }: { check: PlotHoleCheck }) {
  const { t } = useTranslation('assistant')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const date = useDate()
  const stop = useStopPlotHoleCheck(scope)
  const [showDismissed, setShowDismissed] = useState(false)
  const summary = check.check
  const running = summary.status === 'running'
  const open = check.plotHoles.filter((hole) => !hole.dismissed)
  const dismissed = check.plotHoles.filter((hole) => hole.dismissed)

  return (
    <section aria-labelledby="plot-hole-report" className="flex flex-col gap-3">
      <div className="flex flex-col gap-1">
        <h3 id="plot-hole-report" className="font-medium">
          {t('plotHoles.report', { universe: summary.universe.name, date: date(summary.startedAt) })}
        </h3>
        <p className="text-sm text-muted">
          {summary.scope === 'changed' && summary.since !== null && summary.since !== undefined
            ? t('plotHoles.readSince', { count: summary.pagesTotal, date: date(summary.since) })
            : t('plotHoles.readAll', { count: summary.pagesTotal })}
        </p>
      </div>

      {running ? (
        <div className="flex flex-col gap-2 rounded-sm border border-line p-3">
          <label className="flex flex-col gap-1 text-sm">
            {t('plotHoles.progress', { done: summary.pagesDone, total: summary.pagesTotal })}
            <progress className="h-2 w-full max-w-md" value={summary.pagesDone} max={summary.pagesTotal} />
          </label>
          <p className="text-sm text-muted">{t('plotHoles.leaveHint')}</p>
          <div>
            <Button size="sm" onClick={() => stop.mutate(summary.id)} disabled={stop.isPending}>
              <Square aria-hidden />
              {t('plotHoles.stop')}
            </Button>
          </div>
          {stop.error ? <Alert tone="error">{toMessage(stop.error).message}</Alert> : null}
        </div>
      ) : (
        <Outcome summary={summary} />
      )}

      {open.length === 0 ? (
        <p className="text-sm text-muted">
          {running
            ? t('plotHoles.noneYet')
            : summary.found > 0
              ? t('plotHoles.allDismissed')
              : t('plotHoles.none')}
        </p>
      ) : (
        <ul className="flex flex-col gap-3">
          {open.map((hole) => (
            <li key={hole.id}>
              <PlotHoleCard hole={hole} checkId={summary.id} />
            </li>
          ))}
        </ul>
      )}

      {dismissed.length > 0 ? (
        <div className="flex flex-col gap-3">
          <div>
            <Button
              size="sm"
              variant="ghost"
              onClick={() => setShowDismissed((now) => !now)}
              aria-expanded={showDismissed}
            >
              {showDismissed
                ? t('plotHoles.hideDismissed', { count: dismissed.length })
                : t('plotHoles.showDismissed', { count: dismissed.length })}
            </Button>
          </div>
          {showDismissed ? (
            <ul className="flex flex-col gap-3">
              {dismissed.map((hole) => (
                <li key={hole.id}>
                  <PlotHoleCard hole={hole} checkId={summary.id} />
                </li>
              ))}
            </ul>
          ) : null}
        </div>
      ) : null}
    </section>
  )
}

/** How a finished check ended, and what it couldn't read. */
function Outcome({ summary }: { summary: PlotHoleCheckSummary }) {
  const { t } = useTranslation('assistant')
  const notes: string[] = []
  if (summary.status === 'done') notes.push(t('plotHoles.status.done', { count: summary.found }))
  else if (summary.status === 'stopped')
    notes.push(t('plotHoles.status.stopped', { done: summary.pagesDone, total: summary.pagesTotal }))
  else if (summary.status === 'interrupted')
    notes.push(t('plotHoles.status.interrupted', { done: summary.pagesDone, total: summary.pagesTotal }))
  else if (summary.status === 'failed') notes.push(t(`plotHoles.reason.${summary.reason ?? 'modelFailed'}`))
  if (summary.pagesFailed > 0) notes.push(t('plotHoles.pagesFailed', { count: summary.pagesFailed }))
  if (summary.pagesLeftOut > 0)
    notes.push(t('plotHoles.pagesLeftOut', { count: summary.pagesLeftOut, max: MAX_PAGES_PER_CHECK }))
  const tone = summary.status === 'done' ? 'info' : 'warning'
  return (
    <Alert tone={tone}>
      <span className="flex flex-col gap-1">
        {notes.map((note) => (
          <span key={note}>{note}</span>
        ))}
      </span>
    </Alert>
  )
}

function PlotHoleCard({ hole, checkId }: { hole: PlotHole; checkId: string }) {
  const { t } = useTranslation('assistant')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const dismiss = useDismissPlotHole(scope, checkId)
  return (
    <article
      aria-label={hole.title}
      className={cn(
        'flex flex-col gap-2 rounded-sm border border-line bg-surface p-3',
        hole.dismissed && 'opacity-70',
      )}
    >
      <div className="flex flex-wrap items-center gap-2">
        <Badge tone="muted">{t(`plotHoles.kind.${hole.kind}`)}</Badge>
        <h4 className="font-medium">{hole.title}</h4>
      </div>
      <p className="break-words whitespace-pre-wrap">
        <AnswerParts parts={hole.parts} />
      </p>
      {hole.pages.length > 0 ? (
        <p className="text-sm text-muted">
          {t('plotHoles.pages')}{' '}
          {hole.pages.map((page, index) => (
            <span key={index}>
              {index > 0 ? ', ' : ''}
              {page.link ? <TargetLink link={page.link}>{page.title}</TargetLink> : page.title}
            </span>
          ))}
        </p>
      ) : null}
      <div>
        <Button
          size="sm"
          variant="ghost"
          disabled={dismiss.isPending}
          onClick={() => dismiss.mutate({ id: hole.id, dismissed: !hole.dismissed })}
        >
          {hole.dismissed ? <Undo2 aria-hidden /> : <Check aria-hidden />}
          {hole.dismissed ? t('plotHoles.restore') : t('plotHoles.dismiss')}
        </Button>
      </div>
      {dismiss.error ? <Alert tone="error">{toMessage(dismiss.error).message}</Alert> : null}
    </article>
  )
}

function CheckRow({
  item,
  current,
  onOpen,
  onDelete,
}: {
  item: PlotHoleCheckSummary
  current: boolean
  onOpen: () => void
  onDelete: () => void
}) {
  const { t } = useTranslation('assistant')
  const date = useDate()
  const label = t('plotHoles.row', { date: date(item.startedAt), universe: item.universe.name })
  const state =
    item.status === 'running'
      ? t('plotHoles.rowRunning', { done: item.pagesDone, total: item.pagesTotal })
      : t('plotHoles.rowFound', { count: item.found, open: item.open })
  return (
    <li className="flex items-center gap-1">
      <button
        type="button"
        aria-current={current ? 'true' : undefined}
        onClick={onOpen}
        className={cn(
          'flex min-w-0 flex-1 flex-col rounded-sm px-2 py-2 text-left text-sm hover:bg-ink/6 sm:flex-row sm:gap-2',
          current && 'bg-ink/6 font-medium',
        )}
      >
        <span className="truncate">{label}</span>
        <span className="text-muted">{state}</span>
      </button>
      {item.status === 'running' ? null : (
        <Button
          variant="ghost"
          size="icon"
          className="size-9"
          aria-label={t('plotHoles.deleteCheck', { label })}
          onClick={onDelete}
        >
          <Trash2 aria-hidden />
        </Button>
      )}
    </li>
  )
}
