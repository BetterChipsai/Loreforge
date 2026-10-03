import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { UniverseView } from '@/api/content'
import type { ViewerScope } from '@/api/viewer'

import type { DashboardItem, FeedItem, FeedView, HomeView } from './api'
import { HomePage } from './HomePage'

const GET = vi.hoisted(() => vi.fn())
const POST = vi.hoisted(() => vi.fn())
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, POST },
}))
vi.mock('@/api/users', () => ({ usePlayers: () => ({ players: [], names: new Map() }) }))

const playerScope: ViewerScope = { key: 'mira', headers: {}, isDm: false, viewingAs: null }
const dmScope: ViewerScope = { key: 'dm', headers: {}, isDm: true, viewingAs: null }
const viewAsScope: ViewerScope = {
  key: 'as:mira',
  headers: { 'X-View-As': 'mira' },
  isDm: false,
  viewingAs: 'mira',
}

const MINUTE = 60_000
const minutesAgo = (minutes: number) => new Date(Date.now() - minutes * MINUTE).toISOString()

function ok<T>(data: T) {
  return Promise.resolve({ data, response: { ok: true, status: 200 } as Response })
}
function noContent() {
  return Promise.resolve({ data: undefined, response: { ok: true, status: 204 } as Response })
}
function failure(status: number, code: string) {
  return Promise.resolve({
    error: { error: { code, message: code } },
    response: { ok: false, status, statusText: code } as Response,
  })
}

const vale: UniverseView = {
  id: 'u1',
  name: 'The Vale',
  summary: 'A valley of mines and old grudges.',
  homePage: { id: 'h1', title: 'Welcome to the Vale', slug: 'welcome', kind: 'generic' },
}
const coast: UniverseView = { id: 'u2', name: 'Sword Coast' }

function feedItem(id: string, title: string, minutes: number, summary?: string): FeedItem {
  return {
    page: { id, title, slug: title.toLowerCase().replaceAll(' ', '-'), kind: 'site' },
    universe: { id: 'u1', name: 'The Vale' },
    ...(summary ? { summary } : {}),
    updatedAt: minutesAgo(minutes),
  }
}

function feed(overrides: Partial<FeedView> = {}): FeedView {
  return {
    newForYou: [
      feedItem('f1', 'The sunken bell', 5, 'A bell that rings under the lake.'),
      feedItem('f2', 'Emberfall', 180),
    ],
    more: false,
    previouslyOn: {
      page: { id: 's12', title: 'The flooded crypt', slug: 'the-flooded-crypt', kind: 'sessionLog' },
      number: 12,
      excerpt: 'The party waded into the crypt and found the bell…',
    },
    yourCharacters: [{ id: 'c1', title: 'Mira Ashdown', slug: 'mira-ashdown', kind: 'character' }],
    ...overrides,
  }
}

function draft(id: string, title: string, universe = vale): DashboardItem {
  return {
    page: { id, title, slug: title.toLowerCase(), kind: 'character' },
    universe: { id: universe.id, name: universe.name },
    updatedAt: minutesAgo(10),
  }
}

/** Answers `GET /home` with each of `homes` in turn (the last one repeats). */
function serveHome(...homes: HomeView[]) {
  let call = 0
  GET.mockImplementation((path: string) => {
    if (path !== '/api/v1/home') throw new Error(`unexpected GET ${path}`)
    const home = homes[Math.min(call, homes.length - 1)]
    call += 1
    return ok(home)
  })
}

function renderHome(scope: ViewerScope) {
  const root = createRootRoute({ component: () => <HomePage scope={scope} /> })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
}

beforeEach(() => {
  GET.mockReset()
  POST.mockReset()
})

describe('player home (SPEC §7)', () => {
  it('shows the character, the latest recap, what is new, and the universes', async () => {
    serveHome({ feed: feed(), universes: [vale] })
    renderHome(playerScope)

    expect(await screen.findByRole('heading', { level: 1 })).toHaveTextContent('Welcome to')
    expect(GET).toHaveBeenCalledWith('/api/v1/home', expect.objectContaining({ headers: {} }))

    const character = screen.getByRole('region', { name: 'Your character' })
    expect(within(character).getByRole('link', { name: 'Mira Ashdown' })).toHaveAttribute(
      'href',
      '/p/c1/mira-ashdown',
    )

    const recap = screen.getByRole('region', { name: 'Previously on…' })
    expect(within(recap).getByText('Session 12')).toBeInTheDocument()
    expect(within(recap).getByRole('heading', { name: 'The flooded crypt' })).toBeInTheDocument()
    expect(within(recap).getByText(/waded into the crypt/)).toBeInTheDocument()
    expect(within(recap).getByRole('link', { name: 'Read the full recap' })).toHaveAttribute(
      'href',
      '/p/s12/the-flooded-crypt',
    )

    const news = screen.getByRole('region', { name: 'New for you' })
    const [first, second] = within(news).getAllByRole('listitem')
    if (!first || !second) throw new Error('expected two pages')
    expect(within(first).getByRole('link', { name: 'The sunken bell' })).toHaveAttribute(
      'href',
      '/p/f1/the-sunken-bell',
    )
    expect(first).toHaveTextContent('Site · 5 minutes ago')
    expect(first).toHaveTextContent('A bell that rings under the lake.')
    expect(second).toHaveTextContent('Site · 3 hours ago')
    // One universe: naming it on every page would be noise.
    expect(first).not.toHaveTextContent('The Vale')
    expect(within(first).getByText('5 minutes ago').closest('time')).toHaveAttribute('datetime')
    expect(within(news).getByRole('button', { name: 'Mark all read' })).toBeEnabled()

    const universes = screen.getByRole('region', { name: 'Universes' })
    expect(within(universes).getByRole('link', { name: 'The Vale' })).toHaveAttribute('href', '/u/u1')
    expect(
      within(universes).getByRole('link', { name: 'Open the home page: Welcome to the Vale' }),
    ).toHaveAttribute('href', '/p/h1/welcome')
  })

  it('names the universe of each new page when the player sees several', async () => {
    serveHome({ feed: feed(), universes: [vale, coast] })
    renderHome(playerScope)
    const news = await screen.findByRole('region', { name: 'New for you' })
    expect(within(news).getAllByRole('listitem')[0]).toHaveTextContent('Site · The Vale · 5 minutes ago')
  })

  it('invites the next step when there is nothing to show yet', async () => {
    serveHome({
      feed: { newForYou: [], more: false },
      universes: [vale],
    })
    renderHome(playerScope)

    const news = await screen.findByRole('region', { name: 'New for you' })
    expect(news).toHaveTextContent('You’re all caught up.')
    expect(within(news).queryByRole('button', { name: 'Mark all read' })).not.toBeInTheDocument()
    expect(screen.getByRole('region', { name: 'Previously on…' })).toHaveTextContent('No session recaps yet.')
    // It names the character field the DM fills in, so the player knows what to ask for.
    expect(screen.getByRole('region', { name: 'Your character' })).toHaveTextContent(
      'No character is linked to your account yet. Ask your DM to add you under “Played by” on your character’s page and share it with you.',
    )
  })

  it('leaves out the session number when the player may not see it', async () => {
    const { previouslyOn } = feed()
    if (!previouslyOn) throw new Error('expected a recap')
    serveHome({ feed: feed({ previouslyOn: { ...previouslyOn, number: null } }), universes: [vale] })
    renderHome(playerScope)
    const recap = await screen.findByRole('region', { name: 'Previously on…' })
    expect(recap).not.toHaveTextContent('Session')
    expect(within(recap).getByRole('link', { name: 'The flooded crypt' })).toBeInTheDocument()
  })

  it('says when more pages changed than are listed', async () => {
    serveHome({ feed: feed({ more: true }), universes: [vale] })
    renderHome(playerScope)
    const news = await screen.findByRole('region', { name: 'New for you' })
    expect(news).toHaveTextContent('More pages changed than fit here.')
  })

  it('titles several characters in the plural', async () => {
    serveHome({
      feed: feed({
        yourCharacters: [
          { id: 'c1', title: 'Mira Ashdown', slug: 'mira', kind: 'character' },
          { id: 'c2', title: 'Pip', slug: 'pip', kind: 'character' },
        ],
      }),
      universes: [vale],
    })
    renderHome(playerScope)
    const characters = await screen.findByRole('region', { name: 'Your characters' })
    expect(within(characters).getAllByRole('link')).toHaveLength(2)
  })

  it('shows one empty state when nothing has been shared at all', async () => {
    serveHome({ feed: { newForYou: [], more: false }, universes: [] })
    renderHome(playerScope)
    expect(await screen.findByText(/Nothing has been shared with you yet/)).toBeInTheDocument()
    expect(screen.queryByRole('region', { name: 'New for you' })).not.toBeInTheDocument()
    expect(screen.queryByRole('region', { name: 'Universes' })).not.toBeInTheDocument()
  })
})

describe('mark all read', () => {
  it('starts the feed over and keeps the reader at the section', async () => {
    const user = userEvent.setup()
    serveHome({ feed: feed(), universes: [vale] }, { feed: feed({ newForYou: [] }), universes: [vale] })
    POST.mockImplementation(() => noContent())
    renderHome(playerScope)

    const news = await screen.findByRole('region', { name: 'New for you' })
    await user.click(within(news).getByRole('button', { name: 'Mark all read' }))

    expect(POST).toHaveBeenCalledWith('/api/v1/home/read', { headers: {} })
    await waitFor(() => expect(news).toHaveTextContent('You’re all caught up.'))
    expect(within(news).getByRole('status')).toHaveTextContent('Marked everything read.')
    expect(within(news).getByRole('heading', { name: 'New for you' })).toHaveFocus()
    expect(GET).toHaveBeenCalledTimes(2)
  })

  it('reports a failure', async () => {
    const user = userEvent.setup()
    serveHome({ feed: feed(), universes: [vale] })
    POST.mockImplementation(() => failure(500, 'internal'))
    renderHome(playerScope)

    const news = await screen.findByRole('region', { name: 'New for you' })
    await user.click(within(news).getByRole('button', { name: 'Mark all read' }))
    expect(await within(news).findByRole('alert')).toBeInTheDocument()
    expect(within(news).getAllByRole('listitem')).toHaveLength(2)
  })

  it('is read-only while a DM views as the player', async () => {
    serveHome({ feed: feed(), universes: [vale] })
    renderHome(viewAsScope)

    const news = await screen.findByRole('region', { name: 'New for you' })
    expect(GET).toHaveBeenCalledWith(
      '/api/v1/home',
      expect.objectContaining({ headers: { 'X-View-As': 'mira' } }),
    )
    const button = within(news).getByRole('button', { name: 'Mark all read' })
    expect(button).toBeDisabled()
    expect(button).toHaveAccessibleDescription(/viewing as a player is read-only/)
    expect(POST).not.toHaveBeenCalled()
  })
})

describe('DM dashboard (SPEC §7)', () => {
  it('shows quick create, DM-only drafts and recent edits instead of a feed', async () => {
    serveHome({
      dashboard: {
        drafts: [draft('d1', 'Harrow')],
        recentEdits: [draft('d1', 'Harrow'), draft('d2', 'Aldric')],
      },
      universes: [vale],
    })
    renderHome(dmScope)

    expect(await screen.findByRole('heading', { level: 1, name: 'Dashboard' })).toBeInTheDocument()
    expect(screen.queryByRole('region', { name: 'New for you' })).not.toBeInTheDocument()

    const create = screen.getByRole('region', { name: 'Quick create' })
    for (const name of ['New region or site', 'New character', 'New session log', 'New article']) {
      expect(within(create).getByRole('button', { name })).toBeInTheDocument()
    }
    // One universe: nothing to choose.
    expect(within(create).queryByRole('combobox')).not.toBeInTheDocument()

    const drafts = screen.getByRole('region', { name: 'Drafts' })
    expect(drafts).toHaveTextContent('Pages no player can see yet.')
    expect(within(drafts).getByRole('link', { name: 'Harrow' })).toHaveAttribute('href', '/p/d1/harrow')
    expect(within(drafts).getByRole('listitem')).toHaveTextContent('Character · 10 minutes ago')

    const edits = screen.getByRole('region', { name: 'Recent edits' })
    expect(within(edits).getAllByRole('listitem')).toHaveLength(2)
  })

  it('lets the DM pick the universe to create in when there are several', async () => {
    const user = userEvent.setup()
    serveHome({ dashboard: { drafts: [], recentEdits: [] }, universes: [vale, coast] })
    renderHome(dmScope)

    const create = await screen.findByRole('region', { name: 'Quick create' })
    const select = within(create).getByRole('combobox', { name: 'Create in' })
    expect(select).toHaveValue('u1')
    await user.selectOptions(select, 'u2')
    expect(select).toHaveValue('u2')

    expect(screen.getByRole('region', { name: 'Drafts' })).toHaveTextContent('No drafts.')
    expect(screen.getByRole('region', { name: 'Recent edits' })).toHaveTextContent('No pages yet.')
  })

  it('asks for a universe first when there is none', async () => {
    serveHome({ dashboard: { drafts: [], recentEdits: [] }, universes: [] })
    renderHome(dmScope)

    expect(await screen.findByRole('link', { name: 'Create a universe' })).toHaveAttribute(
      'href',
      '/admin/universes',
    )
    expect(screen.queryByRole('region', { name: 'Quick create' })).not.toBeInTheDocument()
    expect(screen.queryByRole('region', { name: 'Drafts' })).not.toBeInTheDocument()
  })
})
