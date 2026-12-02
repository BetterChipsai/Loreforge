import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Check, Circle, CircleDot, ExternalLink, LoaderCircle } from 'lucide-react'
import { type RefObject, useEffect, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { ApiRequestError } from '@/api/client'
import {
  checkForUpdates,
  installUpdate,
  UPDATE_STEPS,
  type UpdateAvailable,
  type UpdateCheckOutcome,
  type UpdateJob,
  updateKeys,
  UPDATE_FAILURE_REASONS,
  UPDATE_ROLLBACK_REASONS,
  type UpdateResult,
  type UpdateStatus,
  updateStatusQuery,
} from '@/api/updates'
import { useViewerScope } from '@/api/viewer'
import { versionWatch } from '@/app/versionWatch'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { brand } from '@/lib/brand'
import { useBytes } from '@/lib/bytes'
import { cn } from '@/lib/cn'
import { useErrorMessage } from '@/lib/errors'
import { useDateTime } from '@/lib/format'
import { reloadPage } from '@/lib/reload'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

import { Fact, Facts } from './Facts'

/** How often the page asks for the status while an install runs or the server restarts. */
const POLL_MS = 1_000
/** How long the server may stay silent before the page points at its log. */
export const SLOW_AFTER_MS = 120_000

function isOneOf<T extends string>(list: readonly T[], value: string | null | undefined): value is T {
  return typeof value === 'string' && (list as readonly string[]).includes(value)
}

/** The install this page saw running, remembered until the server answers without it. */
interface SeenJob {
  /** The version that ran when the install started. */
  from: string
  startedAt: number
  /** Whether the server stopped answering meanwhile: it restarted. */
  wentAway: boolean
}

/**
 * Whether an install that ended restarted the server (into the new version, or back after a
 * rollback): the page then reloads once, so its code matches the server's. An install that failed
 * before the restart leaves the server as it was, and its result shows in place.
 */
function restarted(view: UpdateStatus, job: SeenJob): boolean {
  if (view.currentVersion !== job.from || job.wentAway) return true
  const result = view.lastResult
  return Boolean(result && result.at >= job.startedAt && result.kind !== 'failed')
}

/**
 * What the last check found, as it reads now. A release it found that is no newer than the version
 * running (it was installed since, say) is no longer offered: this is the latest then. A build that
 * trusts no release key couldn't verify what it found for that reason, not for its signature.
 */
function shownOutcome(
  view: UpdateStatus,
  check: NonNullable<UpdateStatus['lastCheck']>,
): UpdateCheckOutcome | 'noKey' {
  if (check.outcome === 'available' && !view.available) return 'upToDate'
  if (check.outcome === 'unverified' && view.install.reason === 'noKey') return 'noKey'
  return check.outcome
}

/** Whether the release link may be shown: only ever an https address. */
function isHttps(url: string): boolean {
  try {
    return new URL(url).protocol === 'https:'
  } catch {
    return false
  }
}

/**
 * Check and install failures: GitHub's own refusals get this page's words, the rest the app's. A
 * build that trusts no release key (`noKey`) can never verify a release: its check says so instead
 * of blaming the signature.
 */
function useUpdateError(installReason: UpdateStatus['install']['reason']): (error: unknown) => string {
  const { t } = useTranslation()
  const toMessage = useErrorMessage()
  return (error) => {
    if (error instanceof ApiRequestError) {
      if (error.code === 'update_unverified' && installReason === 'noKey') {
        return t('admin.updates.notSupported.noKey')
      }
      if (error.status === 429 && error.code === 'rate_limited') {
        return error.retryAfter === undefined
          ? t('admin.updates.errors.rateLimitedLater')
          : t('admin.updates.errors.rateLimited', { count: Math.max(1, Math.ceil(error.retryAfter / 60)) })
      }
      if (error.status === 503 && error.code === 'unavailable') return t('admin.updates.errors.unavailable')
    }
    return toMessage(error).message
  }
}

/**
 * Admin → Updates (ADR-139, ADR-141): the version that runs, a check of GitHub for a newer
 * release, and its install after a DM confirms it. While an install runs, and while the server
 * restarts into the new version, the page asks for the status every second; once the server answers
 * after a restart, it reloads, and the result shows at the top.
 */
export function UpdatesPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('admin.updates.title'))
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const formatDate = useDateTime()
  const ids = { checkTitle: useId(), checkHint: useId() }
  const progressHeading = useRef<HTMLHeadingElement>(null)
  const resultRef = useRef<HTMLDivElement>(null)

  // While an install runs every request counts: one that fails means the server is restarting.
  const polling = Boolean(queryClient.getQueryData(updateKeys.status(scope))?.job)
  const status = useQuery({
    ...updateStatusQuery(scope),
    enabled: scope.isDm,
    // The last answer still shows the job while the server restarts, so this keeps asking then.
    refetchInterval: (query) => (query.state.data?.job ? POLL_MS : false),
    refetchIntervalInBackground: true,
    ...(polling ? { retry: false } : {}),
  })
  const view = status.data
  const job = view?.job ?? undefined
  const restarting = Boolean(job) && status.isError
  const updateError = useUpdateError(view?.install.reason)

  // How the install this page saw ended, decided when the server answers without it. While it
  // follows one, the app's "was updated" banner stays hidden: this page reloads by itself once the
  // server is back, and keeps it hidden from then on.
  const seen = useRef<SeenJob | null>(null)
  const reloaded = useRef(false)
  const bannerHold = useRef<(() => void) | null>(null)
  useEffect(() => {
    if (status.isError) {
      const followed = seen.current
      if (!followed) return
      followed.wentAway = true
      // Another version answered, though not with a status this page can read (a later release
      // may have moved or refused it): the server is back, on that version.
      const answered = versionWatch.answered()
      if (answered && answered !== followed.from && !reloaded.current) {
        reloaded.current = true
        reloadPage()
      }
      return
    }
    if (!view) {
      // The page follows nothing while it shows nothing (under view-as, say): the banner may tell.
      bannerHold.current?.()
      bannerHold.current = null
      return
    }
    if (view.job) {
      const before = seen.current
      seen.current = {
        from: before?.startedAt === view.job.startedAt ? before.from : view.currentVersion,
        startedAt: view.job.startedAt,
        wentAway: false,
      }
      bannerHold.current ??= versionWatch.hold()
      return
    }
    const ended = seen.current
    seen.current = null
    if (ended && !reloaded.current && restarted(view, ended)) {
      reloaded.current = true
      reloadPage()
    } else if (!reloaded.current) {
      bannerHold.current?.()
      bannerHold.current = null
    }
  }, [view, status.isError, status.errorUpdatedAt])
  // Leaving the page while an install runs leaves the banner to tell about it.
  useEffect(
    () => () => {
      bannerHold.current?.()
      bannerHold.current = null
    },
    [],
  )

  // After two minutes without an answer, point at the server's log.
  const [slowSince, setSlowSince] = useState<number | null>(null)
  const answeredAt = status.dataUpdatedAt
  useEffect(() => {
    if (!restarting) return
    const timer = setTimeout(() => setSlowSince(answeredAt), SLOW_AFTER_MS)
    return () => clearTimeout(timer)
  }, [restarting, answeredAt])
  const slow = restarting && slowSince === answeredAt

  // An install that ends without a restart shows its result at the top of the page, while the
  // steps the DM followed go away: focus moves to the result (and so it scrolls into view), unless
  // the DM put focus somewhere else meanwhile.
  const following = Boolean(job)
  const wasFollowing = useRef(false)
  useEffect(() => {
    const ended = wasFollowing.current && !following && view !== undefined
    wasFollowing.current = following
    if (!ended) return
    const focused = document.activeElement
    if (focused === null || focused === document.body) resultRef.current?.focus()
  }, [following, view])

  const check = useMutation({
    mutationFn: () => checkForUpdates(),
    // The answer belongs to the viewer the check was sent as, never to one switched to meanwhile.
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (next, _variables, { sentAs }) => queryClient.setQueryData(updateKeys.status(sentAs), next),
    // A failed check is remembered too: show its time and outcome.
    onError: (_error, _variables, context) => {
      if (context) void queryClient.invalidateQueries({ queryKey: updateKeys.status(context.sentAs) })
    },
  })

  // The version the dialog asks about: it stays while the dialog is open, even when a refusal
  // (a newer release meanwhile, say) changes what the page offers behind it. `left`: the dialog was
  // closed before the server answered, so a refusal shows on the page instead.
  const [confirming, setConfirming] = useState<{ version: string; open: boolean; left: boolean }>({
    version: '',
    open: false,
    left: false,
  })
  const install = useMutation({
    mutationFn: (version: string) => installUpdate(version),
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (next, _version, { sentAs }) => {
      queryClient.setQueryData(updateKeys.status(sentAs), next)
      setConfirming((dialog) => ({ ...dialog, open: false }))
    },
    // A stale version or a full disk changes what the page should offer: ask again.
    onError: (_error, _version, context) => {
      if (context) void queryClient.invalidateQueries({ queryKey: updateKeys.status(context.sentAs) })
    },
  })

  if (!view) {
    return (
      <div className="flex max-w-3xl flex-col gap-6">
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('admin.updates.title')}</h1>
        {status.isError ? <Alert tone="error">{toMessage(status.error).message}</Alert> : null}
      </div>
    )
  }

  const checksOff = view.checks === 'off'
  const checkHint = checksOff
    ? t('admin.updates.check.offHint')
    : job
      ? t('admin.updates.check.busyHint')
      : undefined
  const lastCheck = view.lastCheck
  const available = view.available ?? undefined
  // The last result belongs to the install before this one while one runs.
  const result = job ? undefined : (view.lastResult ?? undefined)
  const checking = check.isPending

  return (
    <div className="flex max-w-3xl flex-col gap-6">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('admin.updates.title')}</h1>
      <p className="max-w-[68ch] text-muted">{t('admin.updates.intro', { product: brand.productName })}</p>
      {result ? (
        <div ref={resultRef} tabIndex={-1} className="focus:outline-none">
          <ResultAlert result={result} current={view.currentVersion} />
        </div>
      ) : null}
      {status.isError && !job ? <Alert tone="error">{toMessage(status.error).message}</Alert> : null}

      <Facts title={t('admin.updates.server')}>
        <Fact label={t('admin.updates.version')}>{view.currentVersion}</Fact>
        <Fact label={t('admin.updates.variant')}>{t(`admin.updates.variants.${view.variant}`)}</Fact>
        <Fact label={t('admin.updates.checks')}>
          {t(`admin.updates.mode.${view.checks}`, { product: brand.productName })}
        </Fact>
        <Fact label={t('admin.updates.installHere')}>
          {t(`admin.updates.installState.${view.install.reason ?? 'supported'}`)}
        </Fact>
      </Facts>

      <section aria-labelledby={ids.checkTitle} className="flex flex-col items-start gap-3">
        <h2 id={ids.checkTitle} className="font-serif text-xl font-semibold">
          {t('admin.updates.check.title')}
        </h2>
        {/* Announced when a check starts, and when it ends. While a check's own error shows below,
            the outcome it left behind would only say the same again. */}
        <p role="status" className="flex items-center gap-2">
          {checking ? (
            <>
              <LoaderCircle className="size-4 shrink-0 animate-spin text-muted" aria-hidden />
              {t('admin.updates.check.checking')}
            </>
          ) : lastCheck ? (
            [
              t('admin.updates.check.last', { date: formatDate(new Date(lastCheck.at).toISOString()) }),
              check.error ? undefined : t(`admin.updates.check.outcome.${shownOutcome(view, lastCheck)}`),
            ]
              .filter(Boolean)
              .join(' ')
          ) : (
            t('admin.updates.check.never')
          )}
        </p>
        {/* Not `disabled` while it checks: the focused button would drop focus. */}
        <Button
          variant={available ? 'secondary' : 'primary'}
          className="aria-disabled:opacity-50"
          disabled={checksOff || Boolean(job)}
          aria-disabled={checking || undefined}
          aria-describedby={checkHint ? ids.checkHint : undefined}
          onClick={() => {
            if (!checking) check.mutate()
          }}
        >
          {t('admin.updates.check.action')}
        </Button>
        {checkHint ? (
          <p id={ids.checkHint} className="max-w-[68ch] text-sm text-muted">
            {checkHint}
          </p>
        ) : null}
        {check.error ? <Alert tone="error">{updateError(check.error)}</Alert> : null}
      </section>

      {job ? <Progress job={job} restarting={restarting} slow={slow} headingRef={progressHeading} /> : null}

      {available ? (
        <AvailableRelease
          available={available}
          view={view}
          installing={Boolean(job)}
          installError={confirming.left && install.error ? updateError(install.error) : undefined}
          onInstall={() => {
            install.reset()
            setConfirming({ version: available.version, open: true, left: false })
          }}
        />
      ) : null}

      <ConfirmDialog
        open={confirming.open}
        onOpenChange={(open) =>
          setConfirming((dialog) => ({ ...dialog, open, left: !open && install.isPending }))
        }
        title={t('admin.updates.confirm.title', { version: confirming.version })}
        description={t('admin.updates.confirm.body', { product: brand.productName })}
        confirmLabel={t('admin.updates.confirm.action')}
        onConfirm={() => install.mutate(confirming.version)}
        pending={install.isPending}
        error={install.error ? updateError(install.error) : undefined}
        returnFocusTo={progressHeading}
      />
    </div>
  )
}

function AvailableRelease({
  available,
  view,
  installing,
  installError,
  onInstall,
}: {
  available: UpdateAvailable
  view: UpdateStatus
  installing: boolean
  /** Why the install asked for didn't start, when the dialog that would say so was closed first. */
  installError: string | undefined
  onInstall: () => void
}) {
  const { t } = useTranslation()
  const bytes = useBytes()
  const formatDate = useDateTime()
  const titleId = useId()
  const free = available.freeBytes ?? undefined
  const tooLittle = free !== undefined && free < available.requiredFreeBytes
  const blocked = available.blockedBy ?? undefined
  const reason = view.install.reason ?? undefined
  // The space an install in the app needs means nothing where none can be made.
  const installable = !blocked && !reason
  // A time no Date holds (the server refuses one, ADR-143) is left out rather than thrown on.
  const published =
    typeof available.publishedAt === 'number' && Number.isFinite(new Date(available.publishedAt).getTime())
      ? available.publishedAt
      : undefined

  return (
    <section aria-labelledby={titleId} className="flex flex-col items-start gap-4 border-t border-line pt-4">
      <h2 id={titleId} className="font-serif text-xl font-semibold">
        {t('admin.updates.available.title', { version: available.version })}
      </h2>
      {published !== undefined || installable ? (
        <dl className="flex w-full flex-col divide-y divide-line border-y border-line">
          {published !== undefined ? (
            <Fact label={t('admin.updates.available.published')}>
              {formatDate(new Date(published).toISOString())}
            </Fact>
          ) : null}
          {installable ? (
            <>
              <Fact label={t('admin.updates.available.needed')}>{bytes(available.requiredFreeBytes)}</Fact>
              <Fact label={t('admin.updates.available.free')}>
                {free === undefined ? t('admin.updates.available.freeUnknown') : bytes(free)}
              </Fact>
            </>
          ) : null}
        </dl>
      ) : null}
      {available.notes ? (
        <div className="flex flex-col gap-2">
          <h3 className="text-lg font-semibold">{t('admin.updates.available.notes')}</h3>
          {/* Plain text from the signed manifest: its line breaks kept, nothing read as markup, and a
              long address broken anywhere rather than widening the page on a phone. */}
          <p className="max-w-[68ch] wrap-anywhere whitespace-pre-wrap">{available.notes}</p>
        </div>
      ) : null}
      {isHttps(available.releaseUrl) ? (
        <a
          href={available.releaseUrl}
          target="_blank"
          rel="noopener noreferrer"
          className="inline-flex items-center gap-1.5 text-sm text-verdigris underline underline-offset-4"
        >
          <ExternalLink className="size-4" aria-hidden />
          {t('admin.updates.available.releasePage')}
        </a>
      ) : null}

      {reason === 'platform' ? (
        // No release runs here: this server isn't the image, so pulling one wouldn't update it.
        <Alert className="max-w-[68ch]">{t('admin.updates.notSupported.platform')}</Alert>
      ) : blocked ? (
        <div className="flex max-w-[68ch] flex-col gap-3">
          <Alert>{t(`admin.updates.blocked.${blocked}`)}</Alert>
          {available.imageReason ? (
            <div className="flex flex-col gap-1">
              <p className="text-sm text-muted">{t('admin.updates.blocked.fromRelease')}</p>
              <p className="wrap-anywhere whitespace-pre-wrap">{available.imageReason}</p>
            </div>
          ) : null}
          <p>{t('admin.updates.blocked.pull')}</p>
          <pre className="overflow-x-auto rounded-sm border border-line bg-surface p-3 text-sm">
            <code>{t('admin.updates.blocked.pullCommand')}</code>
          </pre>
          <p className="text-sm text-muted">{t('admin.updates.blocked.readme')}</p>
        </div>
      ) : reason ? (
        <Alert className="max-w-[68ch]">{t(`admin.updates.notSupported.${reason}`)}</Alert>
      ) : installing ? null : (
        <>
          {tooLittle ? <Alert tone="error">{t('admin.updates.available.tooLittle')}</Alert> : null}
          {installError ? <Alert tone="error">{installError}</Alert> : null}
          <Button variant="primary" onClick={onInstall}>
            {t('admin.updates.available.install')}
          </Button>
        </>
      )}
    </section>
  )
}

function Progress({
  job,
  restarting,
  slow,
  headingRef,
}: {
  job: UpdateJob
  restarting: boolean
  slow: boolean
  headingRef: RefObject<HTMLHeadingElement | null>
}) {
  const { t } = useTranslation()
  const bytes = useBytes()
  const ids = { title: useId(), download: useId() }
  // Restarting is the last step, whatever the server said last.
  const current = restarting ? UPDATE_STEPS.length - 1 : UPDATE_STEPS.indexOf(job.step)
  const step = UPDATE_STEPS[current] ?? job.step
  const done = job.doneBytes ?? 0
  const total = job.totalBytes ?? undefined

  return (
    <section aria-labelledby={ids.title} className="flex flex-col gap-4 border-t border-line pt-4">
      <h2
        id={ids.title}
        ref={headingRef}
        tabIndex={-1}
        className="font-serif text-xl font-semibold focus:outline-none"
      >
        {t('admin.updates.progress.title', { version: job.version })}
      </h2>
      <ol className="flex flex-col gap-2">
        {UPDATE_STEPS.map((name, index) => (
          <li
            key={name}
            aria-current={index === current ? 'step' : undefined}
            className={cn(
              'flex items-center gap-2 text-sm',
              index === current && 'font-medium',
              index > current && 'text-muted',
            )}
          >
            {index < current ? (
              <Check className="size-4 shrink-0 text-verdigris" aria-hidden />
            ) : index === current ? (
              <CircleDot className="size-4 shrink-0" aria-hidden />
            ) : (
              <Circle className="size-4 shrink-0" aria-hidden />
            )}
            {t(`admin.updates.progress.steps.${name}`)}
            {index < current ? <span className="sr-only"> {t('admin.updates.progress.done')}</span> : null}
          </li>
        ))}
      </ol>
      {step === 'download' ? (
        <div className="flex w-full max-w-sm flex-col gap-1">
          <label htmlFor={ids.download} className="text-sm">
            {t('admin.updates.progress.download')}
          </label>
          <progress
            id={ids.download}
            value={total === undefined ? undefined : done}
            max={total}
            className={cn(
              'h-2 w-full appearance-none overflow-hidden rounded-sm bg-line',
              '[&::-moz-progress-bar]:bg-verdigris [&::-webkit-progress-bar]:bg-line [&::-webkit-progress-value]:bg-verdigris',
            )}
          />
          <span className="text-sm text-muted tabular-nums">
            {total === undefined
              ? bytes(done)
              : t('admin.updates.progress.downloaded', { done: bytes(done), total: bytes(total) })}
          </span>
        </div>
      ) : null}
      {/* Announces each new step, the restart, and a server that stays silent; the download's
          bytes and the command to copy stay out of it. */}
      <div aria-live="polite" className="flex max-w-[68ch] flex-col gap-2">
        <p className="text-sm">
          {restarting
            ? t('admin.updates.progress.restarting')
            : t('admin.updates.progress.now', {
                step: current + 1,
                total: UPDATE_STEPS.length,
                name: t(`admin.updates.progress.steps.${step}`),
              })}
        </p>
        {slow ? <p>{t('admin.updates.progress.slow')}</p> : null}
      </div>
      {slow ? (
        <pre className="max-w-[68ch] overflow-x-auto rounded-sm border border-line bg-surface p-3 text-sm">
          <code>{t('admin.updates.progress.logsCommand')}</code>
        </pre>
      ) : null}
    </section>
  )
}

function ResultAlert({ result, current }: { result: UpdateResult; current: string }) {
  const { t } = useTranslation()
  const formatDate = useDateTime()
  const reason = result.reason ?? undefined
  let message: string
  let detail: string | undefined
  if (result.kind === 'updated') {
    message = result.from
      ? t('admin.updates.result.updated', { from: result.from, to: result.to })
      : t('admin.updates.result.updatedTo', { to: result.to })
  } else if (result.kind === 'rolledBack') {
    // The version that came back is the one that runs now.
    message = t('admin.updates.result.rolledBack', { back: result.from ?? current, to: result.to })
    detail = isOneOf(UPDATE_ROLLBACK_REASONS, reason)
      ? t(`admin.updates.result.rollback.${reason}`)
      : undefined
  } else {
    message = t('admin.updates.result.failed', { to: result.to })
    detail = isOneOf(UPDATE_FAILURE_REASONS, reason) ? t(`admin.updates.result.failure.${reason}`) : undefined
  }
  return (
    <Alert tone={result.kind === 'updated' ? 'success' : 'error'}>
      <p>{message}</p>
      {detail ? <p>{detail}</p> : null}
      <p className="text-muted">
        {t('admin.updates.result.at', { date: formatDate(new Date(result.at).toISOString()) })}
      </p>
    </Alert>
  )
}
