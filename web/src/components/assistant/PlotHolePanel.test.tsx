import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { PlotHole, PlotHoleCheck, PlotHoleCheckSummary, PlotHoles } from '@/api/plotHoles'
import { scopeFor, type ViewerScope } from '@/api/viewer'

import { AssistantPage, type AssistantLocation } from './AssistantPage'

const { GET, POST, PUT, DELETE, viewer } = vi.hoisted(() => ({
  GET: vi.fn(),
  POST: vi.fn(),
  PUT: vi.fn(),
  DELETE: vi.fn(),
  viewer: { scope: null as ViewerScope | null },
}))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, POST, PUT, DELETE },
}))
vi.mock('@/api/viewer', async (original) => ({
  ...(await original<typeof import('@/api/viewer')>()),
  useViewerScope: () => viewer.scope,
}))

const PLAYER: ViewerScope = scopeFor({ id: 'p1', role: 'player' }, null)
const DM: ViewerScope = scopeFor({ id: 'dm1', role: 'dm' }, null)
const AS_PLAYER: ViewerScope = scopeFor({ id: 'dm1', role: 'dm' }, 'p1')
const ASHFALL = { id: '0190a3b4-0000-7000-8000-0000000000a1', name: 'Ashfall' }
const DEEPWOOD = { id: '0190a3b4-0000-7000-8000-0000000000a2', name: 'Deepwood' }
const MIRA = '0190a3b4-0000-7000-8000-000000000001'
const TEMPLE = '0190a3b4-0000-7000-8000-000000000002'

const ok = (data: unknown, status = 200) => ({ data, response: { ok: true, status } })
const fail = (status: number, code: string) => ({
  error: { error: { code, message: code } },
  response: { ok: false, status, headers: new Headers() },
})

function summary(id: string, extra: Partial<PlotHoleCheckSummary> = {}): PlotHoleCheckSummary {
  return {
    id,
    universe: ASHFALL,
    startedBy: 'gamemaster',
    scope: 'all',
    since: null,
    status: 'done',
    reason: null,
    pagesTotal: 3,
    pagesDone: 3,
    pagesFailed: 0,
    pagesLeftOut: 0,
    startedAt: Date.UTC(2026, 11, 20, 20, 0),
    finishedAt: Date.UTC(2026, 11, 20, 20, 10),
    found: 0,
    open: 0,
    ...extra,
  }
}

const AGE: PlotHole = {
  id: 'h1',
  kind: 'contradiction',
  title: 'Mira’s age',
  parts: [
    { type: 'link', text: 'Mira', link: { kind: 'page', id: MIRA } },
    { type: 'text', text: ' is 30, but The Temple makes her 52.' },
  ],
  pages: [
    { title: 'Mira', link: { kind: 'page', id: MIRA } },
    { title: 'The Temple', link: { kind: 'page', id: TEMPLE } },
    { title: 'Old notes' },
  ],
  dismissed: false,
}

interface Backend {
  available: boolean
  overview: PlotHoles
  checks: Record<string, PlotHoleCheck>
  universes: Array<typeof ASHFALL>
}

let backend: Backend

function serve() {
  GET.mockImplementation((path: string, options?: { params?: { path: { id: string } } }) => {
    if (path === '/api/v1/chat/status')
      return Promise.resolve(
        ok({ available: backend.available, maxMessageChars: 100, cloud: false, rulebooksWithheld: false }),
      )
    if (path === '/api/v1/chat/conversations') return Promise.resolve(ok({ items: [] }))
    if (path === '/api/v1/universes') return Promise.resolve(ok(backend.universes))
    if (path === '/api/v1/plot-holes') return Promise.resolve(ok(backend.overview))
    if (path === '/api/v1/plot-holes/checks/{id}') {
      const found = backend.checks[options?.params?.path.id ?? '']
      return Promise.resolve(found ? ok(found) : fail(404, 'not_found'))
    }
    return Promise.resolve(fail(404, 'not_found'))
  })
}

function Host({ start }: { start: AssistantLocation }) {
  const [at, setAt] = useState(start)
  return (
    <AssistantPage
      conversationId={at.c}
      composing={at.composing}
      holes={at.holes}
      check={at.check}
      onNavigate={setAt}
    />
  )
}

function renderPage(start: AssistantLocation = {}) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const root = createRootRoute({ component: () => <Host start={start} /> })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  render(
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return { user: userEvent.setup(), queryClient }
}

const finder = () => screen.findByRole('region', { name: 'Plothole finder' })

beforeEach(() => {
  for (const mock of [GET, POST, PUT, DELETE]) mock.mockReset()
  viewer.scope = DM
  backend = {
    available: true,
    overview: { available: true, cloud: false, running: null, checks: [] },
    checks: {},
    universes: [ASHFALL],
  }
  serve()
})

describe('the Plothole finder', () => {
  it.each([
    ['a player', PLAYER],
    ['a DM viewing as a player', AS_PLAYER],
  ])('has no button for %s, and the finder never opens', async (_who, scope) => {
    viewer.scope = scope
    renderPage({ holes: true })
    expect(await screen.findByRole('button', { name: 'New chat' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Plothole finder' })).toBeNull()
    expect(screen.queryByRole('region', { name: 'Plothole finder' })).toBeNull()
    expect(GET).not.toHaveBeenCalledWith('/api/v1/plot-holes', expect.anything())
  })

  it('opens from its own button next to New chat', async () => {
    const { user } = renderPage()
    await user.click(await screen.findByRole('button', { name: 'Plothole finder' }))
    const panel = await finder()
    expect(await within(panel).findByRole('button', { name: 'Find plot holes' })).toBeEnabled()
    expect(within(panel).getByRole('radio', { name: 'Pages changed since the last check' })).toBeChecked()
    expect(within(panel).getByText(/This takes a while/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Plothole finder' })).toHaveAttribute('aria-current', 'page')
  })

  it('starts a check of the chosen universe and shows it running, then stops it', async () => {
    backend.universes = [ASHFALL, DEEPWOOD]
    const running = summary('k1', {
      universe: DEEPWOOD,
      status: 'running',
      pagesDone: 0,
      finishedAt: null,
    })
    POST.mockImplementation((path: string) => {
      if (path === '/api/v1/plot-holes/checks') {
        backend.overview = { ...backend.overview, running: 'k1', checks: [running] }
        backend.checks.k1 = { check: running, plotHoles: [] }
        return Promise.resolve(ok(backend.checks.k1, 201))
      }
      const stopped = summary('k1', { universe: DEEPWOOD, status: 'stopped', pagesDone: 1 })
      backend.overview = { ...backend.overview, running: null, checks: [stopped] }
      backend.checks.k1 = { check: stopped, plotHoles: [] }
      return Promise.resolve(ok(backend.checks.k1))
    })
    const { user } = renderPage({ holes: true })
    const panel = await finder()

    await user.selectOptions(await within(panel).findByRole('combobox', { name: 'Universe' }), 'Deepwood')
    await user.click(within(panel).getByRole('radio', { name: 'Every page (up to 100)' }))
    await user.click(within(panel).getByRole('button', { name: 'Find plot holes' }))

    expect(POST).toHaveBeenCalledWith('/api/v1/plot-holes/checks', {
      body: { universeId: DEEPWOOD.id, scope: 'all', language: 'en' },
      headers: DM.headers,
    })
    expect(await within(panel).findByText('Checked 0 of 3 pages')).toBeInTheDocument()
    expect(within(panel).getByRole('progressbar')).toHaveAttribute('max', '3')
    expect(within(panel).getByText('No plot holes found yet.')).toBeInTheDocument()
    // One check at a time: no second start while it runs, and no delete for the running one.
    expect(within(panel).queryByRole('button', { name: 'Find plot holes' })).toBeNull()
    expect(within(panel).queryByRole('button', { name: /^Delete check/ })).toBeNull()

    await user.click(within(panel).getByRole('button', { name: 'Stop' }))
    expect(POST).toHaveBeenCalledWith('/api/v1/plot-holes/checks/{id}/stop', {
      params: { path: { id: 'k1' } },
      headers: DM.headers,
    })
    expect(await within(panel).findByText('Stopped after 1 of 3 pages.')).toBeInTheDocument()
    expect(await within(panel).findByRole('button', { name: 'Find plot holes' })).toBeEnabled()
  })

  it('lists what a check found, links the pages, and dismisses a plot hole', async () => {
    const done = summary('k1', { found: 1, open: 1 })
    backend.overview = { ...backend.overview, checks: [done] }
    backend.checks.k1 = { check: done, plotHoles: [AGE] }
    PUT.mockImplementation(() => Promise.resolve(ok({ ...AGE, dismissed: true } satisfies PlotHole)))
    const { user } = renderPage({ holes: true })
    const panel = await finder()

    const card = await within(panel).findByRole('article', { name: 'Mira’s age' })
    expect(within(panel).getByText('Done: 1 possible plot hole.')).toBeInTheDocument()
    expect(within(card).getByText('Contradiction')).toBeInTheDocument()
    expect(within(card).getByText(/is 30, but The Temple makes her 52/)).toBeInTheDocument()
    const links = within(card).getAllByRole('link', { name: 'Mira' })
    expect(links).toHaveLength(2)
    for (const link of links) expect(link).toHaveAttribute('href', expect.stringContaining(MIRA))
    expect(within(card).getByRole('link', { name: 'The Temple' })).toHaveAttribute(
      'href',
      expect.stringContaining(TEMPLE),
    )
    // A page the DM can no longer open (in the trash) is named without a link.
    expect(within(card).getByText(/Old notes/)).toBeInTheDocument()
    expect(within(card).queryByRole('link', { name: 'Old notes' })).toBeNull()

    await user.click(within(card).getByRole('button', { name: 'Dismiss' }))
    expect(PUT).toHaveBeenCalledWith('/api/v1/plot-holes/findings/{id}', {
      params: { path: { id: 'h1' } },
      body: { dismissed: true },
      headers: DM.headers,
    })
    expect(await within(panel).findByText('You dismissed every plot hole of this check.')).toBeInTheDocument()
    expect(within(panel).queryByRole('article', { name: 'Mira’s age' })).toBeNull()
    await user.click(within(panel).getByRole('button', { name: 'Show 1 dismissed' }))
    const again = within(panel).getByRole('article', { name: 'Mira’s age' })
    expect(within(again).getByRole('button', { name: 'Bring back' })).toBeInTheDocument()
  })

  it('says why a check ended early and what it left out', async () => {
    const failed = summary('k1', {
      status: 'failed',
      reason: 'cloudLimit',
      pagesDone: 2,
      pagesFailed: 1,
      pagesLeftOut: 4,
    })
    backend.overview = { ...backend.overview, checks: [failed] }
    backend.checks.k1 = { check: failed, plotHoles: [] }
    renderPage({ holes: true })
    const panel = await finder()
    expect(
      await within(panel).findByText('Stopped: the cloud model reached its daily limit.'),
    ).toBeInTheDocument()
    expect(within(panel).getByText('The model gave no usable answer for 1 page.')).toBeInTheDocument()
    expect(
      within(panel).getByText(
        '4 more pages weren’t checked: a check reads at most 100, newest changes first.',
      ),
    ).toBeInTheDocument()
    expect(within(panel).getByText('No plot holes found.')).toBeInTheDocument()
  })

  it('shows the server’s reason when a check cannot start', async () => {
    POST.mockResolvedValue(fail(422, 'plot_holes_nothing_to_check'))
    const { user } = renderPage({ holes: true })
    const panel = await finder()
    await user.click(await within(panel).findByRole('button', { name: 'Find plot holes' }))
    expect(await within(panel).findByText(/Nothing to check: no page changed/)).toBeInTheDocument()
  })

  it('cannot start while the model is unavailable', async () => {
    backend.overview = { ...backend.overview, available: false }
    renderPage({ holes: true })
    const panel = await finder()
    expect(await within(panel).findByRole('button', { name: 'Find plot holes' })).toBeDisabled()
    expect(within(panel).getByText('The Assistant isn’t available right now.')).toBeInTheDocument()
  })

  it('opens an earlier check and deletes one after asking', async () => {
    const latest = summary('k2', { found: 0, startedAt: Date.UTC(2026, 11, 20, 21, 0) })
    const earlier = summary('k1', { found: 1, open: 1, universe: DEEPWOOD })
    backend.overview = { ...backend.overview, checks: [latest, earlier] }
    backend.checks.k2 = { check: latest, plotHoles: [] }
    backend.checks.k1 = { check: earlier, plotHoles: [AGE] }
    DELETE.mockImplementation(() => {
      backend.overview = { ...backend.overview, checks: [latest] }
      delete backend.checks.k1
      return Promise.resolve(ok(undefined, 204))
    })
    const { user } = renderPage({ holes: true })
    const panel = await finder()

    expect(await within(panel).findByText('No plot holes found.')).toBeInTheDocument()
    await user.click(within(panel).getByRole('button', { name: /Deepwood.*1 found, 1 open/ }))
    expect(await within(panel).findByRole('article', { name: 'Mira’s age' })).toBeInTheDocument()

    await user.click(within(panel).getByRole('button', { name: /^Delete check: .*Deepwood/ }))
    const dialog = await screen.findByRole('dialog')
    await user.click(within(dialog).getByRole('button', { name: 'Delete check' }))
    expect(DELETE).toHaveBeenCalledWith('/api/v1/plot-holes/checks/{id}', {
      params: { path: { id: 'k1' } },
      headers: DM.headers,
    })
    await waitFor(() => expect(within(panel).queryByRole('article', { name: 'Mira’s age' })).toBeNull())
    expect(within(panel).queryByRole('button', { name: /Deepwood/ })).toBeNull()
  })
})
