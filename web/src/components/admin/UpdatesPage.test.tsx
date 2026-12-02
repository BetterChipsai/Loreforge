import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import type { Middleware } from 'openapi-fetch'

import {
  UPDATE_FAILURE_REASONS,
  UPDATE_ROLLBACK_REASONS,
  type UpdateAvailable,
  type UpdateJobStep,
  type UpdateResult,
  type UpdateStatus,
} from '@/api/updates'
import type { ViewerScope } from '@/api/viewer'
import { createVersionWatch, VERSION_HEADER, type VersionWatch } from '@/app/versionWatch'
import { UpdatesNavLink } from '@/components/nav/UpdatesNavLink'
import { UpdatedBanner } from '@/components/UpdatedBanner'
import { formatBytes } from '@/lib/bytes'

import en from '@/i18n/locales/en/common.json'

import { SLOW_AFTER_MS, UpdatesPage } from './UpdatesPage'

const { GET, POST, reloadPage, viewer, watch } = vi.hoisted(() => ({
  GET: vi.fn(),
  POST: vi.fn(),
  reloadPage: vi.fn(),
  viewer: { scope: null as ViewerScope | null },
  /** The app's version watch, a fresh one for each test, of a page loaded from 0.2.0. */
  watch: { current: null as VersionWatch | null },
}))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, POST },
}))
vi.mock('@/api/viewer', () => ({ useViewerScope: () => viewer.scope }))
vi.mock('@/lib/reload', () => ({ reloadPage }))
vi.mock('@/app/versionWatch', async (original) => {
  const actual = await original<typeof import('@/app/versionWatch')>()
  const current = (): VersionWatch => {
    if (!watch.current) throw new Error('no version watch')
    return watch.current
  }
  const versionWatch: VersionWatch = {
    // Registered on the real API client when it loads, before any test made a watch.
    middleware: { onResponse: (params) => current().middleware.onResponse?.(params) },
    updated: () => current().updated(),
    answered: () => current().answered(),
    subscribe: (listener) => current().subscribe(listener),
    hold: () => current().hold(),
  }
  return { ...actual, versionWatch }
})

type ResponseParams = Parameters<NonNullable<Middleware['onResponse']>>[0]

/** What the app's version watch sees of an answer: the version of the server that sent it. */
function answeredBy(version: string) {
  const response = new Response(null, { headers: { [VERSION_HEADER]: version } })
  void watch.current?.middleware.onResponse?.({ response } as ResponseParams)
}

const DM: ViewerScope = { key: 'dm', headers: {}, isDm: true, viewingAs: null }
const AS_PLAYER: ViewerScope = { key: 'as:p1', headers: { 'X-View-As': 'p1' }, isDm: false, viewingAs: 'p1' }
const MIB = 1024 * 1024
const CHECKED_AT = Date.UTC(2026, 10, 30, 13, 5)
const STARTED_AT = Date.UTC(2026, 10, 30, 14, 0)
const LATER = STARTED_AT + 90_000

const idle: UpdateStatus = {
  currentVersion: '0.2.0',
  variant: 'base',
  checks: 'manual',
  install: { supported: true },
}

const notes = 'Faster maps.\n<b>Not bold</b>\n\tKept as typed.'
const release: UpdateAvailable = {
  version: '0.3.0',
  publishedAt: Date.UTC(2026, 10, 28, 9, 30),
  notes,
  releaseUrl: 'https://github.com/BetterChipsai/Loreforge/releases/tag/v0.3.0',
  requiredFreeBytes: 300 * MIB,
  freeBytes: 20 * 1024 * MIB,
}
const available: UpdateStatus = {
  ...idle,
  lastCheck: { at: CHECKED_AT, outcome: 'available' },
  available: release,
}

function running(step: UpdateJobStep, bytes?: { done: number; total: number }): UpdateStatus {
  return {
    ...available,
    job: {
      version: '0.3.0',
      step,
      startedAt: STARTED_AT,
      ...(bytes ? { doneBytes: bytes.done, totalBytes: bytes.total } : {}),
    },
  }
}

function ok(data: unknown, status = 200) {
  return { data, response: { ok: true, status, headers: new Headers() } as Response }
}

function refused(status: number, code: string, headers: Record<string, string> = {}) {
  return {
    error: { error: { code, message: code } },
    response: { ok: false, status, statusText: code, headers: new Headers(headers) } as Response,
  }
}

/** An error answer, from the server of `version`. */
interface Refusal {
  refused: number
  code: string
  version: string
}

/** The server's answers to `GET /admin/updates`, one per request, the last one from then on. */
function serve(...answers: (UpdateStatus | Refusal | 'down')[]) {
  let index = 0
  GET.mockImplementation(() => {
    const answer = answers[Math.min(index, answers.length - 1)]
    index += 1
    if (answer === 'down') return Promise.reject(new TypeError('Failed to fetch'))
    if (answer && 'refused' in answer) {
      act(() => answeredBy(answer.version))
      return Promise.resolve(refused(answer.refused, answer.code))
    }
    if (answer) act(() => answeredBy(answer.currentVersion))
    return Promise.resolve(ok(answer))
  })
}

function wrap(
  children: ReactNode,
  retry: number | false = false,
  client = new QueryClient({ defaultOptions: { queries: { retry } } }),
) {
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>
}

/** The page, with queries retried as often as `retry` says unless the page says otherwise. */
function renderPage(retry: number | false = false) {
  render(wrap(<UpdatesPage />, retry))
  return userEvent.setup({ advanceTimers: (ms) => vi.advanceTimersByTime(ms) })
}

/** A request that answers only when the test says so. */
function deferred<T>() {
  let resolve: (value: T) => void = () => undefined
  const promise = new Promise<T>((done) => {
    resolve = done
  })
  return { promise, resolve }
}

function fact(label: string) {
  const term = screen.getByText(label, { selector: 'dt' })
  return term.nextElementSibling?.textContent
}

const dateTime = (ms: number) =>
  new Intl.DateTimeFormat('en', { dateStyle: 'medium', timeStyle: 'short' }).format(new Date(ms))

/** Lets the page's next poll happen, and its answer arrive. */
const tick = (ms = 1_000) => act(() => vi.advanceTimersByTimeAsync(ms))

beforeEach(() => {
  GET.mockReset()
  POST.mockReset()
  reloadPage.mockReset()
  viewer.scope = DM
  watch.current = createVersionWatch('0.2.0')
  vi.useFakeTimers({ shouldAdvanceTime: true })
})

afterEach(() => {
  vi.useRealTimers()
})

describe('the updates page', () => {
  it('shows the version, the build and the check mode, and checks on request', async () => {
    serve({ ...idle, lastCheck: { at: CHECKED_AT, outcome: 'upToDate' } })
    const user = renderPage()
    expect(await screen.findByRole('heading', { level: 1, name: 'Updates' })).toBeInTheDocument()
    expect(GET).toHaveBeenCalledWith('/api/v1/admin/updates')
    expect(fact('Version')).toBe('0.2.0')
    expect(fact('Build')).toBe('Standard')
    expect(fact('Update checks (UPDATE_CHECK)')).toBe(
      'Manual. Loreforge asks GitHub only when a DM chooses Check for updates.',
    )
    expect(fact('Installing in the app')).toBe('Possible on this server')
    expect(
      screen.getByText(`Last checked ${dateTime(CHECKED_AT)}. This is the latest release.`),
    ).toBeInTheDocument()
    expect(screen.queryByRole('heading', { name: /is available/ })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Install update' })).not.toBeInTheDocument()

    POST.mockResolvedValue(ok(available))
    await user.click(screen.getByRole('button', { name: 'Check for updates' }))
    expect(POST).toHaveBeenCalledWith('/api/v1/admin/updates/check')
    expect(
      await screen.findByText(`Last checked ${dateTime(CHECKED_AT)}. A newer release is available.`),
    ).toBeInTheDocument()
    expect(screen.getByRole('heading', { level: 2, name: 'Version 0.3.0 is available' })).toBeInTheDocument()

    // Nothing polls while no install runs.
    const asked = GET.mock.calls.length
    await tick(5_000)
    expect(GET).toHaveBeenCalledTimes(asked)
  })

  it('names the Sourcebooks build and the daily check', async () => {
    serve({ ...idle, variant: 'rag', checks: 'daily' })
    renderPage()
    expect(await screen.findByText('Not checked yet.')).toBeInTheDocument()
    expect(fact('Build')).toBe('With Sourcebooks')
    expect(fact('Update checks (UPDATE_CHECK)')).toBe(
      'Daily. Loreforge also asks GitHub once a day by itself and shows DMs when a new release is out.',
    )
  })

  it('explains how to turn checks on when they are off, and offers no switch for it', async () => {
    serve({ ...idle, checks: 'off', install: { supported: false, reason: 'checksOff' } })
    renderPage()
    const button = await screen.findByRole('button', { name: 'Check for updates' })
    expect(button).toBeDisabled()
    expect(button).toHaveAccessibleDescription(
      "To check for updates, set UPDATE_CHECK to manual or daily in the server's environment, then restart it. With Docker Compose, set it in the .env file next to docker-compose.yml and run docker compose up -d (docker compose restart keeps the old setting).",
    )
    expect(fact('Update checks (UPDATE_CHECK)')).toBe('Off. Loreforge never contacts GitHub.')
    expect(fact('Installing in the app')).toBe('Not while update checks are off')
    expect(screen.getByText('Not checked yet.')).toBeInTheDocument()
    expect(screen.queryByRole('checkbox')).not.toBeInTheDocument()
    expect(screen.queryByRole('switch')).not.toBeInTheDocument()
  })

  it('shows a newer release with its notes as plain text, and installs it once confirmed', async () => {
    serve(available)
    const user = renderPage()
    const section = (await screen.findByRole('heading', { level: 2, name: 'Version 0.3.0 is available' }))
      .parentElement!
    expect(fact('Published')).toBe(dateTime(release.publishedAt!))
    expect(fact('Free space needed')).toBe(formatBytes(300 * MIB, 'en'))
    expect(fact('Free space now')).toBe(formatBytes(20 * 1024 * MIB, 'en'))
    expect(screen.queryByText(/isn't enough free space/)).not.toBeInTheDocument()

    // The notes keep their line breaks and tabs, and markup in them stays text.
    const text = within(section).getByText(/Faster maps\./)
    expect(text.textContent).toBe(notes)
    // A long address in them wraps instead of widening the page on a phone.
    expect(text).toHaveClass('whitespace-pre-wrap', 'wrap-anywhere')
    expect(text.querySelector('b')).toBeNull()

    const link = within(section).getByRole('link', { name: 'Release page' })
    expect(link).toHaveAttribute('href', release.releaseUrl)
    expect(link).toHaveAttribute('target', '_blank')
    expect(link).toHaveAttribute('rel', 'noopener noreferrer')

    await user.click(within(section).getByRole('button', { name: 'Install update' }))
    const dialog = await screen.findByRole('dialog', { name: 'Install version 0.3.0?' })
    expect(dialog).toHaveAccessibleDescription(
      'Loreforge makes a backup first. Then the wiki is offline for about a minute while the server restarts, and other open tabs ask to reload. If the new version fails to start, the current one comes back by itself.',
    )
    expect(POST).not.toHaveBeenCalled()

    const started = running('download', { done: 0, total: 12 * MIB })
    POST.mockResolvedValue(ok(started, 202))
    serve(started)
    await user.click(within(dialog).getByRole('button', { name: 'Install update' }))
    expect(POST).toHaveBeenCalledWith('/api/v1/admin/updates/install', { body: { version: '0.3.0' } })
    const heading = await screen.findByRole('heading', { level: 2, name: 'Installing version 0.3.0' })
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    await waitFor(() => expect(heading).toHaveFocus())
    expect(screen.queryByRole('button', { name: 'Install update' })).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Check for updates' })).toHaveAccessibleDescription(
      'An update is being installed. Check again when it has finished.',
    )
  })

  it('warns when the disk has too little free space', async () => {
    serve({ ...available, available: { ...release, freeBytes: 100 * MIB } })
    renderPage()
    expect(
      await screen.findByText(
        "There isn't enough free space for this update. Free some space in the data directory first.",
      ),
    ).toBeInTheDocument()
    // The server measures again when asked to install.
    expect(screen.getByRole('button', { name: 'Install update' })).toBeEnabled()
  })

  it('leaves out what the release doesn’t say, and says when the free space is unknown', async () => {
    serve({ ...available, available: { ...release, freeBytes: null, publishedAt: null, notes: '' } })
    renderPage()
    await screen.findByRole('heading', { level: 2, name: 'Version 0.3.0 is available' })
    expect(fact('Free space now')).toBe('Unknown')
    expect(screen.queryByText('Published', { selector: 'dt' })).not.toBeInTheDocument()
    expect(screen.queryByRole('heading', { name: "What's new" })).not.toBeInTheDocument()
  })

  it('leaves out a publication time no date can hold', async () => {
    serve({ ...available, available: { ...release, publishedAt: 8.64e15 + 1 } })
    renderPage()
    await screen.findByRole('heading', { level: 2, name: 'Version 0.3.0 is available' })
    expect(screen.queryByText('Published', { selector: 'dt' })).not.toBeInTheDocument()
  })

  it.each([
    ['image', 'This release needs a new image: it changes more than the program inside it.'],
    ['runtime', 'This release is built for a newer image.'],
    ['launcher', 'This release needs a newer launcher, which comes with the new image.'],
    [
      'sourcebooks',
      'This release works with another version of the Sourcebooks service. The service is built from your copy of the repository: check out the new release there (git checkout) and rebuild the service too (docker compose --profile rag up -d --build).',
    ],
    ['platform', "This release has no program for this server's platform and build."],
  ] as const)('explains a release blocked by %s and how to pull the image', async (blockedBy, text) => {
    serve({ ...available, available: { ...release, blockedBy } })
    renderPage()
    expect(await screen.findByText(text)).toBeInTheDocument()
    expect(
      screen.getByText('To update, pull the new image and restart the server. With Docker Compose:'),
    ).toBeInTheDocument()
    expect(screen.getByText(/docker compose pull/, { selector: 'code' }).textContent).toBe(
      'docker compose pull\ndocker compose up -d',
    )
    // A pinned version and the Sourcebooks service built from the checkout don't move by
    // themselves.
    expect(
      screen.getByText(
        "If LOREFORGE_TAG names a version, set it to the new one first. With Sourcebooks, check out the new release and rebuild the service as well. The README's Upgrades section has every step.",
      ),
    ).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Install update' })).not.toBeInTheDocument()
    expect(screen.queryByText('The release says:')).not.toBeInTheDocument()
    // The space an install in the app needs means nothing for pulling an image.
    expect(screen.queryByText('Free space needed', { selector: 'dt' })).not.toBeInTheDocument()
    expect(screen.queryByText('Free space now', { selector: 'dt' })).not.toBeInTheDocument()
    expect(fact('Published')).toBe(dateTime(release.publishedAt!))
  })

  it('names no facts for a release only a newer image reads', async () => {
    serve({
      ...available,
      available: { ...release, publishedAt: null, notes: '', blockedBy: 'image' },
    })
    renderPage()
    const section = (await screen.findByRole('heading', { level: 2, name: 'Version 0.3.0 is available' }))
      .parentElement!
    expect(section.querySelector('dl')).toBeNull()
  })

  it('tells a server that isn’t the image to update the way it was installed, not to pull one', async () => {
    serve({
      ...available,
      install: { supported: false, reason: 'platform' },
      available: { ...release, blockedBy: 'platform' },
    })
    renderPage()
    expect(
      await screen.findByText(
        'Updates can be installed in the app only in the Docker image on Linux, on x86-64 or ARM64. Update this server the way you installed it.',
      ),
    ).toBeInTheDocument()
    expect(screen.queryByText(/pull the new image/)).not.toBeInTheDocument()
    expect(screen.queryByText(/docker compose pull/)).not.toBeInTheDocument()
    expect(
      screen.queryByText("This release has no program for this server's platform and build."),
    ).not.toBeInTheDocument()
    expect(screen.queryByText('Free space needed', { selector: 'dt' })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Install update' })).not.toBeInTheDocument()
  })

  it('shows the release’s own reason for needing a new image as text', async () => {
    const imageReason = 'The Sourcebooks service changed. <i>Rebuild</i> it.'
    serve({ ...available, available: { ...release, blockedBy: 'image', imageReason } })
    renderPage()
    expect(await screen.findByText('The release says:')).toBeInTheDocument()
    const reason = screen.getByText(imageReason)
    expect(reason.querySelector('i')).toBeNull()
    expect(reason).toHaveClass('whitespace-pre-wrap', 'wrap-anywhere')
    expect(screen.queryByRole('button', { name: 'Install update' })).not.toBeInTheDocument()
  })

  it.each([
    [
      'platform',
      'Not on this platform',
      'Updates can be installed in the app only in the Docker image on Linux, on x86-64 or ARM64. Update this server the way you installed it.',
    ],
    [
      'checksOff',
      'Not while update checks are off',
      'An install asks GitHub for the release, and update checks are off. To install in the app, set UPDATE_CHECK to manual or daily and restart the server (with Docker Compose, docker compose up -d).',
    ],
    [
      'noKey',
      'Not with this build: it trusts no release key',
      "This build trusts no release key, so it can't verify a release. Update the image instead, as the README describes.",
    ],
    [
      'noexec',
      'Not while the data directory is mounted noexec',
      "The data directory is mounted noexec, so the new version can't run from it. Mount it without noexec, or update the image instead.",
    ],
  ] as const)('says why this server can’t install updates (%s)', async (reason, state, text) => {
    serve({ ...available, install: { supported: false, reason } })
    renderPage()
    expect(await screen.findByText(text)).toBeInTheDocument()
    expect(fact('Installing in the app')).toBe(state)
    expect(screen.queryByRole('button', { name: 'Install update' })).not.toBeInTheDocument()
  })

  it.each([
    ['check', 1, 'Check the release again'],
    ['download', 2, 'Download the new version'],
    ['verify', 3, 'Verify it against the signed release'],
    ['test', 4, 'Test it on a copy of the database'],
    ['backup', 5, 'Back up the wiki'],
    ['settle', 6, 'Wait for map images to finish'],
    ['restart', 7, 'Restart into the new version'],
  ] as const)('marks the step an install is at (%s)', async (step, number, label) => {
    serve(running(step))
    renderPage()
    await screen.findByRole('heading', { level: 2, name: 'Installing version 0.3.0' })
    const steps = within(screen.getByRole('list')).getAllByRole('listitem')
    expect(steps).toHaveLength(7)
    expect(screen.getByRole('listitem', { current: 'step' })).toHaveTextContent(label)
    steps.forEach((item, index) => {
      if (index < number - 1) expect(item).toHaveTextContent('(done)')
      else expect(item).not.toHaveTextContent('(done)')
    })
    expect(screen.getByText(`Step ${number} of 7: ${label}`).closest('[aria-live="polite"]')).not.toBeNull()
    expect(screen.getByRole('button', { name: 'Check for updates' })).toBeDisabled()
    expect(screen.queryByRole('button', { name: 'Install update' })).not.toBeInTheDocument()
    expect(screen.queryByRole('progressbar') !== null).toBe(step === 'download')
  })

  it('shows the download’s progress and keeps asking while the install runs', async () => {
    serve(
      running('download', { done: 3 * MIB, total: 12 * MIB }),
      running('download', { done: 9 * MIB, total: 12 * MIB }),
      running('verify'),
    )
    renderPage()
    const bar = await screen.findByRole('progressbar', { name: 'Download' })
    expect(bar).toHaveAttribute('value', String(3 * MIB))
    expect(bar).toHaveAttribute('max', String(12 * MIB))
    expect(screen.getByText('3 MB of 12 MB')).toBeInTheDocument()
    await tick()
    expect(await screen.findByText('9 MB of 12 MB')).toBeInTheDocument()
    await tick()
    expect(await screen.findByText('Step 3 of 7: Verify it against the signed release')).toBeInTheDocument()
    expect(screen.queryByRole('progressbar')).not.toBeInTheDocument()
  })

  it('says it is restarting while the server doesn’t answer, then reloads once when it is back updated', async () => {
    const updated: UpdateStatus = {
      ...idle,
      currentVersion: '0.3.0',
      lastResult: { kind: 'updated', from: '0.2.0', to: '0.3.0', at: LATER },
    }
    serve(running('restart'), 'down', 'down', updated)
    // Retried, a request would take seconds to fail: while an install runs, the page doesn't retry.
    renderPage(3)
    expect(await screen.findByText('Step 7 of 7: Restart into the new version')).toBeInTheDocument()
    await tick()
    expect(
      await screen.findByText('Restarting… This page reloads when the server answers again.'),
    ).toBeInTheDocument()
    expect(GET).toHaveBeenCalledTimes(2)
    // A server that is restarting isn't an error.
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(screen.getByRole('listitem', { current: 'step' })).toHaveTextContent(
      'Restart into the new version',
    )
    await tick()
    expect(reloadPage).not.toHaveBeenCalled()
    await tick()
    await waitFor(() => expect(reloadPage).toHaveBeenCalledTimes(1))
    // Polling stops once the server answers without an install.
    const asked = GET.mock.calls.length
    await tick(5_000)
    expect(GET).toHaveBeenCalledTimes(asked)
    expect(reloadPage).toHaveBeenCalledTimes(1)
  })

  it('reloads once the server is back after a rollback, on the version it ran before', async () => {
    const rolledBack: UpdateStatus = {
      ...available,
      lastResult: { kind: 'rolledBack', from: '0.2.0', to: '0.3.0', at: LATER, reason: 'did_not_start' },
    }
    serve(running('restart'), 'down', rolledBack)
    renderPage()
    await screen.findByText('Step 7 of 7: Restart into the new version')
    await tick()
    await screen.findByText('Restarting… This page reloads when the server answers again.')
    await tick()
    await waitFor(() => expect(reloadPage).toHaveBeenCalledTimes(1))
  })

  it.each([
    [
      'the version changed, though no request failed',
      [running('settle'), { ...idle, currentVersion: '0.3.0' }] as const,
    ],
    ['the server went away, though nothing was recorded', [running('restart'), 'down', available] as const],
  ])('reloads once the install ended in a restart: %s', async (_case, answers) => {
    serve(...answers)
    renderPage()
    await screen.findByRole('heading', { level: 2, name: 'Installing version 0.3.0' })
    await tick()
    await tick()
    await waitFor(() => expect(reloadPage).toHaveBeenCalledTimes(1))
  })

  it('reloads once when another version answers, even though it refuses the status', async () => {
    serve(running('restart'), 'down', { refused: 404, code: 'not_found', version: '0.3.0' })
    renderPage()
    await screen.findByText('Step 7 of 7: Restart into the new version')
    await tick()
    await screen.findByText('Restarting… This page reloads when the server answers again.')
    await tick()
    await waitFor(() => expect(reloadPage).toHaveBeenCalledTimes(1))
    await tick(5_000)
    expect(reloadPage).toHaveBeenCalledTimes(1)
  })

  it('keeps waiting while the version that ran refuses the status', async () => {
    serve(running('restart'), { refused: 503, code: 'unavailable', version: '0.2.0' })
    renderPage()
    await screen.findByText('Step 7 of 7: Restart into the new version')
    await tick()
    expect(
      await screen.findByText('Restarting… This page reloads when the server answers again.'),
    ).toBeInTheDocument()
    await tick(5_000)
    expect(reloadPage).not.toHaveBeenCalled()
  })

  describe('and the app’s banner saying the server was updated', () => {
    const MESSAGE = 'Loreforge was updated. Reload to continue.'
    const updated: UpdateStatus = {
      ...idle,
      currentVersion: '0.3.0',
      lastResult: { kind: 'updated', from: '0.2.0', to: '0.3.0', at: LATER },
    }

    /** The page, and apart from it the banner the app shows above every page. */
    function renderWithBanner() {
      render(<UpdatedBanner watch={watch.current ?? undefined} />)
      const page = render(wrap(<UpdatesPage />))
      return page.unmount
    }

    it('keeps it hidden while it follows an install, since it reloads by itself', async () => {
      serve(running('restart'), 'down', updated)
      renderWithBanner()
      await screen.findByText('Step 7 of 7: Restart into the new version')
      await tick()
      await tick()
      await waitFor(() => expect(reloadPage).toHaveBeenCalledTimes(1))
      expect(screen.queryByText(MESSAGE)).not.toBeInTheDocument()
      // Other answers from the new version, before the reload takes effect, change nothing.
      act(() => answeredBy('0.3.0'))
      await tick(5_000)
      expect(screen.queryByText(MESSAGE)).not.toBeInTheDocument()
      expect(reloadPage).toHaveBeenCalledTimes(1)
    })

    it('leaves it to tell about the update once the page is left during an install', async () => {
      serve(running('download', { done: MIB, total: 12 * MIB }))
      const leave = renderWithBanner()
      await screen.findByText('Step 2 of 7: Download the new version')
      leave()
      act(() => answeredBy('0.3.0'))
      expect(await screen.findByText(MESSAGE)).toBeInTheDocument()
      expect(reloadPage).not.toHaveBeenCalled()
    })

    it('lets it show while the page follows nothing under view-as, and holds it again after', async () => {
      serve(running('download', { done: MIB, total: 12 * MIB }))
      render(<UpdatedBanner watch={watch.current ?? undefined} />)
      const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
      const { rerender } = render(wrap(<UpdatesPage />, false, client))
      await screen.findByText('Step 2 of 7: Download the new version')

      viewer.scope = AS_PLAYER
      rerender(wrap(<UpdatesPage />, false, client))
      await waitFor(() => expect(screen.queryByText(/Step 2 of 7/)).not.toBeInTheDocument())
      // The server came back on 0.3.0 meanwhile, and answers the player's view.
      act(() => answeredBy('0.3.0'))
      expect(await screen.findByText(MESSAGE)).toBeInTheDocument()
      expect(reloadPage).not.toHaveBeenCalled()

      // Back in the DM's own view, the page follows the install again, and reloads by itself.
      viewer.scope = DM
      rerender(wrap(<UpdatesPage />, false, client))
      await waitFor(() => expect(screen.queryByText(MESSAGE)).not.toBeInTheDocument())
    })

    it('lets it show once an install that failed before the restart is over', async () => {
      const failed: UpdateStatus = {
        ...available,
        lastResult: { kind: 'failed', from: '0.2.0', to: '0.3.0', at: LATER, reason: 'preflight' },
      }
      serve(running('test'), failed)
      renderWithBanner()
      await screen.findByText('Step 4 of 7: Test it on a copy of the database')
      await tick()
      await screen.findByRole('alert')
      expect(screen.queryByText(MESSAGE)).not.toBeInTheDocument()
      // The image was updated by hand, say: the page doesn't reload for that, so the banner asks.
      act(() => answeredBy('0.3.0'))
      expect(await screen.findByText(MESSAGE)).toBeInTheDocument()
      expect(reloadPage).not.toHaveBeenCalled()
    })
  })

  it('shows an install that failed before the restart in place, without reloading', async () => {
    const failed: UpdateStatus = {
      ...available,
      lastResult: { kind: 'failed', from: '0.2.0', to: '0.3.0', at: LATER, reason: 'preflight' },
    }
    serve(running('test'), failed)
    renderPage()
    await screen.findByText('Step 4 of 7: Test it on a copy of the database')
    // Focus is where the confirm dialog left it: on the steps, which go away.
    act(() => screen.getByRole('heading', { level: 2, name: 'Installing version 0.3.0' }).focus())
    await tick()
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('The update to 0.3.0 failed. Nothing changed.')
    expect(alert).toHaveTextContent('The new version failed its test on a copy of the database.')
    // Focus follows to the result, so it is in view and read next.
    await waitFor(() => expect(alert.parentElement).toHaveFocus())
    expect(screen.queryByRole('heading', { name: 'Installing version 0.3.0' })).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Install update' })).toBeEnabled()
    const asked = GET.mock.calls.length
    await tick(5_000)
    expect(GET).toHaveBeenCalledTimes(asked)
    expect(reloadPage).not.toHaveBeenCalled()
  })

  it('points at the server’s log after two minutes without an answer', async () => {
    serve(running('restart'), 'down')
    renderPage()
    await screen.findByText('Step 7 of 7: Restart into the new version')
    await tick()
    await screen.findByText('Restarting… This page reloads when the server answers again.')
    await tick(SLOW_AFTER_MS - 2_000)
    expect(screen.queryByText(/hasn't answered/)).not.toBeInTheDocument()
    await tick(2_000)
    const slow = await screen.findByText(
      "The server hasn't answered for 2 minutes. Its log says why it isn't back. With Docker Compose:",
    )
    // Announced in the live region that said "Restarting…"; the command to copy stays out of it.
    const region = slow.closest('[aria-live="polite"]')
    expect(region).toHaveTextContent('Restarting… This page reloads when the server answers again.')
    // Shown as text to copy, never as something the page runs.
    const command = screen.getByText('docker compose logs loreforge', { selector: 'code' })
    expect(region?.contains(command)).toBe(false)
    expect(screen.queryByRole('button', { name: /logs/ })).not.toBeInTheDocument()
    expect(reloadPage).not.toHaveBeenCalled()
  })

  const result = (
    kind: UpdateResult['kind'],
    reason?: string,
    from: string | null = '0.2.0',
  ): UpdateResult => ({
    kind,
    from,
    to: '0.3.0',
    at: LATER,
    ...(reason ? { reason } : {}),
  })

  it.each([
    [result('updated'), 'status', 'Updated from 0.2.0 to 0.3.0.', undefined],
    [result('updated', undefined, null), 'status', 'Updated to 0.3.0.', undefined],
    [
      result('rolledBack', 'did_not_start'),
      'alert',
      "Rolled back to 0.2.0. Version 0.3.0 didn't work, so the version before it came back by itself, with every edit kept.",
      "The new version didn't start, or failed its own check, twice.",
    ],
    [
      result('rolledBack', 'unverified', null),
      'alert',
      // Without a known `from`, the version that came back is the one running.
      'Rolled back to 0.2.0.',
      "The new version's files no longer matched the signed release.",
    ],
    [
      result('rolledBack', 'exec_failed'),
      'alert',
      'Rolled back to 0.2.0.',
      "The server couldn't run the new version's program.",
    ],
    [
      result('failed', 'interrupted'),
      'alert',
      'The update to 0.3.0 failed. Nothing changed.',
      'The server stopped before the update could finish.',
    ],
    [result('failed', 'unavailable'), 'alert', 'failed', 'The download from GitHub failed. Try again later.'],
    [result('failed', 'unverified'), 'alert', 'failed', "The download didn't match the signed release."],
    [
      result('failed', 'storage'),
      'alert',
      'failed',
      "A file couldn't be written, for example because the disk is full.",
    ],
    [
      result('failed', 'noexec'),
      'alert',
      'failed',
      "The data directory is mounted noexec, so the new version can't run from it.",
    ],
    [
      result('failed', 'baseline'),
      'alert',
      'failed',
      "The current version couldn't read the database to compare the test with, for example because it was busy. Try again.",
    ],
    [
      result('failed', 'preflight'),
      'alert',
      'failed',
      'The new version failed its test on a copy of the database.',
    ],
    [
      result('failed', 'preflight_timeout'),
      'alert',
      'failed',
      "The new version's test on a copy of the database took too long.",
    ],
    [
      result('failed', 'migration_too_long'),
      'alert',
      'failed',
      'Updating the database would take too long for an install in the app. Update the image instead.',
    ],
    [result('failed', 'backup'), 'alert', 'failed', 'The backup before the update failed.'],
    [
      result('failed', 'busy'),
      'alert',
      'failed',
      'A command kept the database open. Try again when it has finished.',
    ],
    [
      result('failed', 'snapshot_failed'),
      'alert',
      'failed',
      "The copy of the database for a rollback couldn't be made, so the server restarted with the current version.",
    ],
    [result('failed', 'something_new'), 'alert', 'The update to 0.3.0 failed. Nothing changed.', undefined],
  ] as const)('reports how the last update ended (%#)', async (last, role, message, detail) => {
    serve({ ...idle, lastResult: last })
    renderPage()
    await screen.findByRole('heading', { level: 1, name: 'Updates' })
    const alert = screen
      .getAllByRole(role)
      .find((element) => element.textContent?.includes(`On ${dateTime(LATER)}.`))!
    expect(alert).toBeDefined()
    expect(alert).toHaveTextContent(message)
    if (detail) expect(alert).toHaveTextContent(detail)
    else expect(alert.querySelectorAll('p')).toHaveLength(2)
  })

  it('hides the last result while a new install runs', async () => {
    serve({ ...running('backup'), lastResult: result('failed', 'busy') })
    renderPage()
    await screen.findByText('Step 5 of 7: Back up the wiki')
    expect(screen.queryByText(/failed/)).not.toBeInTheDocument()
  })

  it.each([
    [
      refused(429, 'rate_limited', { 'Retry-After': '300' }),
      'GitHub asked us to wait. Try again in 5 minutes.',
    ],
    [
      refused(429, 'rate_limited', { 'Retry-After': '61' }),
      'GitHub asked us to wait. Try again in 2 minutes.',
    ],
    [
      refused(429, 'rate_limited', { 'Retry-After': '20' }),
      'GitHub asked us to wait. Try again in 1 minute.',
    ],
    [refused(429, 'rate_limited'), 'GitHub asked us to wait. Try again later.'],
    [
      refused(503, 'unavailable'),
      "GitHub can't be reached right now. Check the server's internet connection, or try again later.",
    ],
    [
      refused(409, 'update_checks_off'),
      'Update checks are turned off on this server. To allow them, set UPDATE_CHECK to manual or daily and restart.',
    ],
    [
      refused(502, 'update_unverified'),
      'A newer release was found, but its signature could not be verified, so it isn’t offered. Try again later, or update the image by hand.',
    ],
  ])('says why a check failed (%#)', async (answer, message) => {
    serve(idle)
    const user = renderPage()
    POST.mockResolvedValue(answer)
    await user.click(await screen.findByRole('button', { name: 'Check for updates' }))
    expect(await screen.findByRole('alert')).toHaveTextContent(message)
    // A failed check is remembered too, so the page asks for the status again.
    await waitFor(() => expect(GET).toHaveBeenCalledTimes(2))
  })

  it.each([
    [
      refused(429, 'rate_limited', { 'Retry-After': '120' }),
      'GitHub asked us to wait. Try again in 2 minutes.',
    ],
    [
      refused(503, 'unavailable'),
      "GitHub can't be reached right now. Check the server's internet connection, or try again later.",
    ],
    [
      refused(507, 'update_no_space'),
      'There isn’t enough free disk space for the update. Free some space in the data directory and try again.',
    ],
    [refused(409, 'update_stale'), 'This version is no longer the latest release. Check for updates again.'],
    [
      refused(409, 'download_in_progress'),
      'A backup or export is already being prepared. Try again when it has finished.',
    ],
  ])('says in the dialog why an install didn’t start (%#)', async (answer, message) => {
    serve(available)
    const user = renderPage()
    await user.click(await screen.findByRole('button', { name: 'Install update' }))
    const dialog = await screen.findByRole('dialog')
    POST.mockResolvedValue(answer)
    await user.click(within(dialog).getByRole('button', { name: 'Install update' }))
    expect(await within(dialog).findByRole('alert')).toHaveTextContent(message)
    expect(screen.queryByRole('heading', { name: 'Installing version 0.3.0' })).not.toBeInTheDocument()
  })
  it('keeps asking about the version it opened for when a newer one turns up meanwhile', async () => {
    serve(available, { ...available, available: { ...release, version: '0.3.1' } })
    const user = renderPage()
    await user.click(await screen.findByRole('button', { name: 'Install update' }))
    const dialog = await screen.findByRole('dialog', { name: 'Install version 0.3.0?' })
    POST.mockResolvedValue(refused(409, 'update_stale'))
    await user.click(within(dialog).getByRole('button', { name: 'Install update' }))
    expect(await within(dialog).findByRole('alert')).toHaveTextContent(
      'This version is no longer the latest release. Check for updates again.',
    )
    // The page asked again, and offers the newer release once the dialog is closed.
    expect(await screen.findByText('Version 0.3.1 is available')).toBeInTheDocument()
    expect(screen.getByRole('dialog', { name: 'Install version 0.3.0?' })).toBe(dialog)
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    // The dialog said why; the page doesn't say it again.
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Install update' }))
    expect(await screen.findByRole('dialog', { name: 'Install version 0.3.1?' })).toBeInTheDocument()
    expect(POST).toHaveBeenCalledTimes(1)
  })

  it('leaves focus where the DM put it when an install ends in place', async () => {
    const failed: UpdateStatus = {
      ...available,
      lastResult: { kind: 'failed', from: '0.2.0', to: '0.3.0', at: LATER, reason: 'busy' },
    }
    serve(running('test'), failed)
    renderPage()
    await screen.findByText('Step 4 of 7: Test it on a copy of the database')
    const link = screen.getByRole('link', { name: 'Release page' })
    act(() => link.focus())
    await tick()
    await screen.findByRole('alert')
    expect(link).toHaveFocus()
  })

  it('says this is the latest once the release the last check found is the one running', async () => {
    // After an install of what the check found: no check has run since, and 0.3.0 runs now.
    serve({
      ...idle,
      currentVersion: '0.3.0',
      lastCheck: { at: CHECKED_AT, outcome: 'available' },
      lastResult: { kind: 'updated', from: '0.2.0', to: '0.3.0', at: LATER },
    })
    renderPage()
    expect(
      await screen.findByText(`Last checked ${dateTime(CHECKED_AT)}. This is the latest release.`),
    ).toBeInTheDocument()
    expect(screen.queryByText(/A newer release is available/)).not.toBeInTheDocument()
  })

  it.each([
    ['unavailable', "GitHub couldn't be reached."],
    ['rateLimited', 'GitHub asked us to wait.'],
    ['unverified', "A newer release was found, but its signature couldn't be verified, so it isn't offered."],
  ] as const)('says how the last check went (%s)', async (outcome, text) => {
    serve({ ...idle, lastCheck: { at: CHECKED_AT, outcome } })
    renderPage()
    expect(await screen.findByText(`Last checked ${dateTime(CHECKED_AT)}. ${text}`)).toHaveAttribute(
      'role',
      'status',
    )
  })

  it('says a build without a release key can’t verify a release, rather than blaming its signature', async () => {
    serve({
      ...idle,
      install: { supported: false, reason: 'noKey' },
      lastCheck: { at: CHECKED_AT, outcome: 'unverified' },
    })
    const user = renderPage()
    expect(
      await screen.findByText(
        `Last checked ${dateTime(CHECKED_AT)}. A newer release was found, but this build trusts no release key, so it can't verify it.`,
      ),
    ).toBeInTheDocument()
    POST.mockResolvedValue(refused(502, 'update_unverified'))
    await user.click(screen.getByRole('button', { name: 'Check for updates' }))
    expect(await screen.findByRole('alert')).toHaveTextContent(
      "This build trusts no release key, so it can't verify a release. Update the image instead, as the README describes.",
    )
  })

  it('says why a check failed once, without repeating it in the status line', async () => {
    serve(idle, { ...idle, lastCheck: { at: LATER, outcome: 'unavailable' } })
    const user = renderPage()
    POST.mockResolvedValue(refused(503, 'unavailable'))
    await user.click(await screen.findByRole('button', { name: 'Check for updates' }))
    expect(await screen.findByRole('alert')).toHaveTextContent("GitHub can't be reached right now.")
    expect(await screen.findByText(`Last checked ${dateTime(LATER)}.`)).toHaveAttribute('role', 'status')
    expect(screen.queryByText(/GitHub couldn't be reached\./)).not.toBeInTheDocument()
  })

  it('says it is checking while GitHub is asked, and keeps focus on the button', async () => {
    serve(idle)
    const user = renderPage()
    const answer = deferred<ReturnType<typeof ok>>()
    POST.mockReturnValue(answer.promise)
    const button = await screen.findByRole('button', { name: 'Check for updates' })
    await user.click(button)
    expect(await screen.findByText('Checking GitHub…')).toHaveAttribute('role', 'status')
    expect(button).toHaveAttribute('aria-disabled', 'true')
    expect(button).toBeEnabled()
    expect(button).toHaveFocus()
    // Another click while it checks asks nothing more.
    await user.click(button)
    expect(POST).toHaveBeenCalledTimes(1)

    act(() => answer.resolve(ok(available)))
    expect(
      await screen.findByText(`Last checked ${dateTime(CHECKED_AT)}. A newer release is available.`),
    ).toBeInTheDocument()
    expect(button).not.toHaveAttribute('aria-disabled')
    expect(button).toHaveFocus()
  })

  it('says why an install didn’t start when the dialog was closed before the answer came', async () => {
    serve(available)
    const user = renderPage()
    await user.click(await screen.findByRole('button', { name: 'Install update' }))
    const dialog = await screen.findByRole('dialog')
    const answer = deferred<ReturnType<typeof refused>>()
    POST.mockReturnValue(answer.promise)
    await user.click(within(dialog).getByRole('button', { name: 'Install update' }))
    await user.keyboard('{Escape}')
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())

    act(() => answer.resolve(refused(507, 'update_no_space')))
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'There isn’t enough free disk space for the update. Free some space in the data directory and try again.',
    )
    // Asking again starts afresh.
    await user.click(screen.getByRole('button', { name: 'Install update' }))
    const again = await screen.findByRole('dialog')
    expect(within(again).queryByRole('alert')).not.toBeInTheDocument()
    expect(screen.queryByText(/enough free disk space/)).not.toBeInTheDocument()
  })

  it.each([
    'http://github.com/BetterChipsai/Loreforge/releases/tag/v0.3.0',
    'javascript:alert(1)',
    '/BetterChipsai/Loreforge/releases/tag/v0.3.0',
    'not an address',
  ])('links no release page that isn’t https (%s)', async (releaseUrl) => {
    serve({ ...available, available: { ...release, releaseUrl } })
    renderPage()
    await screen.findByRole('heading', { level: 2, name: 'Version 0.3.0 is available' })
    expect(screen.queryByRole('link', { name: 'Release page' })).not.toBeInTheDocument()
    expect(screen.queryByRole('link')).not.toBeInTheDocument()
    expect(screen.getByText(/Faster maps\./)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Install update' })).toBeInTheDocument()
  })

  it('reloads once a newer result turns up, though the version is the same and no request failed', async () => {
    const rolledBack: UpdateStatus = {
      ...available,
      lastResult: { kind: 'rolledBack', from: '0.2.0', to: '0.3.0', at: LATER, reason: 'did_not_start' },
    }
    serve(running('restart'), rolledBack)
    renderPage()
    await screen.findByText('Step 7 of 7: Restart into the new version')
    await tick()
    await waitFor(() => expect(reloadPage).toHaveBeenCalledTimes(1))
  })

  it('doesn’t take a result from before the install for how it ended', async () => {
    serve(running('backup'), {
      ...available,
      lastResult: { kind: 'updated', from: '0.1.0', to: '0.2.0', at: CHECKED_AT },
    })
    renderPage()
    await screen.findByText('Step 5 of 7: Back up the wiki')
    await tick()
    expect(await screen.findByText('Updated from 0.1.0 to 0.2.0.')).toBeInTheDocument()
    await tick(3_000)
    expect(reloadPage).not.toHaveBeenCalled()
  })

  it.each(['check', 'install'] as const)(
    'keeps the %s’s answer for the DM it was sent as, not for a view switched to meanwhile',
    async (action) => {
      serve(available)
      const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
      const { rerender } = render(wrap(<UpdatesPage />, false, client))
      const user = userEvent.setup({ advanceTimers: (ms) => vi.advanceTimersByTime(ms) })
      const answer = deferred<ReturnType<typeof ok>>()
      POST.mockReturnValue(answer.promise)
      if (action === 'check') {
        await user.click(await screen.findByRole('button', { name: 'Check for updates' }))
      } else {
        await user.click(await screen.findByRole('button', { name: 'Install update' }))
        const dialog = await screen.findByRole('dialog')
        await user.click(within(dialog).getByRole('button', { name: 'Install update' }))
      }
      expect(POST).toHaveBeenCalledTimes(1)

      viewer.scope = AS_PLAYER
      rerender(wrap(<UpdatesPage />, false, client))
      const reply: UpdateStatus =
        action === 'check'
          ? { ...available, lastCheck: { at: LATER, outcome: 'available' } }
          : running('check')
      act(() => answer.resolve(ok(reply)))
      await waitFor(() => expect(client.getQueryData(['admin', 'updates', 'dm'])).toEqual(reply))
      expect(client.getQueryData(['admin', 'updates', 'as:p1'])).toBeUndefined()
    },
  )

  it('has copy for exactly the rollback and failure reasons it knows', () => {
    expect(Object.keys(en.admin.updates.result.rollback).sort()).toEqual([...UPDATE_ROLLBACK_REASONS].sort())
    expect(Object.keys(en.admin.updates.result.failure).sort()).toEqual([...UPDATE_FAILURE_REASONS].sort())
  })
})

describe('the Updates link in the sidebar', () => {
  function renderLink() {
    const root = createRootRoute({ component: () => <UpdatesNavLink /> })
    const router = createRouter({ routeTree: root, history: createMemoryHistory() })
    render(wrap(<RouterProvider router={router} />))
  }

  it('shows a badge with words for screen readers while a newer release is known', async () => {
    serve(available)
    renderLink()
    const link = await screen.findByRole('link', { name: 'Updates (update available)' })
    expect(link).toHaveAttribute('href', '/admin/updates')
    expect(within(link).getByText('(update available)')).toHaveClass('sr-only')
    // Sighted DMs see a dot, which screen readers skip.
    expect(link.querySelector('span[aria-hidden="true"]')).toHaveClass('rounded-full', 'bg-verdigris')
  })

  it('shows the badge once the page’s check finds a release, from the same answer', async () => {
    serve(idle)
    const root = createRootRoute({
      component: () => (
        <>
          <UpdatesNavLink />
          <UpdatesPage />
        </>
      ),
    })
    const router = createRouter({ routeTree: root, history: createMemoryHistory() })
    render(wrap(<RouterProvider router={router} />))
    const user = userEvent.setup({ advanceTimers: (ms) => vi.advanceTimersByTime(ms) })
    expect(await screen.findByRole('link', { name: 'Updates' })).toBeInTheDocument()

    POST.mockResolvedValue(ok(available))
    await user.click(await screen.findByRole('button', { name: 'Check for updates' }))
    const link = await screen.findByRole('link', { name: 'Updates (update available)' })
    expect(link.querySelector('span[aria-hidden="true"]')).toHaveClass('bg-verdigris')
    // One status for both: the link asked nothing of its own.
    expect(GET).toHaveBeenCalledTimes(1)
  })

  it('shows no badge when the server knows of no newer release, and doesn’t poll', async () => {
    serve(idle)
    renderLink()
    await waitFor(() => expect(GET).toHaveBeenCalledTimes(1))
    expect(await screen.findByRole('link', { name: 'Updates' })).toBeInTheDocument()
    expect(screen.queryByText('(update available)')).not.toBeInTheDocument()
    await tick(5_000)
    expect(GET).toHaveBeenCalledTimes(1)
  })

  it('doesn’t ask for the status unless the viewer is a DM in their own view', async () => {
    viewer.scope = { key: 'as:p1', headers: { 'X-View-As': 'p1' }, isDm: false, viewingAs: 'p1' }
    serve(available)
    renderLink()
    expect(await screen.findByRole('link', { name: 'Updates' })).toBeInTheDocument()
    expect(GET).not.toHaveBeenCalled()
  })
})
