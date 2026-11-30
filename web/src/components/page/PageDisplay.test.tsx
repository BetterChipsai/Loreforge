import '@/i18n'

import { QueryClient, QueryClientProvider, useQuery } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { contentKeys, type PageView, type TreeNode } from '@/api/content'
import { scopeFor, setViewAs, useViewerScope, type ViewerScope } from '@/api/viewer'

import { PageDisplay } from './PageDisplay'

const updatePage = vi.hoisted(() => vi.fn())
vi.mock('@/api/content', async (original) => ({
  ...(await original<typeof import('@/api/content')>()),
  updatePage,
}))
const updateRelation = vi.hoisted(() => vi.fn())
vi.mock('@/api/relations', async (original) => ({
  ...(await original<typeof import('@/api/relations')>()),
  updateRelation,
}))
vi.mock('@/api/users', () => ({ usePlayers: () => ({ players: [], names: new Map() }) }))

const dmScope: ViewerScope = { key: 'dm', headers: {}, isDm: true, viewingAs: null }
const playerScope: ViewerScope = { key: 'a', headers: {}, isDm: false, viewingAs: null }
const A = { kind: 'players', players: ['a'] } as const
const ALL_PLAYERS = { kind: 'allPlayers' } as const
const DM_ONLY = { kind: 'dm' } as const

function paragraph(text: string) {
  return { type: 'paragraph', content: [{ type: 'text', text }] }
}

/** A secret block for player A, with the same id in the body and in a sheet field. */
function block(text: string) {
  return {
    type: 'secretBlock',
    attrs: { id: 'blk', audience: A, label: null },
    content: [{ type: 'paragraph', content: [{ type: 'text', text }] }],
  }
}

function page(): PageView {
  return {
    id: 'p',
    universe: { id: 'u', name: 'U' },
    kind: 'character',
    title: 'Harrow',
    slug: 'harrow',
    body: { type: 'doc', content: [block('in the body')] },
    sheet: {
      kind: 'character',
      mindHistory: { personalHistory: { value: { type: 'doc', content: [block('in the sheet')] } } },
    } as unknown as PageView['sheet'],
    dm: {
      version: 7,
      audience: { kind: 'allPlayers' },
      effectiveAudience: { kind: 'allPlayers' },
      universeAudience: { kind: 'allPlayers' },
      createdAt: '2026-09-01T00:00:00Z',
      updatedAt: '2026-09-01T00:00:00Z',
      secretBlocks: [
        { id: 'blk', effectiveAudience: A },
        { id: 'blk', slot: { group: 'mindHistory', field: 'personalHistory' }, effectiveAudience: A },
      ],
      mentions: [],
      stillHidden: [],
      relationConflicts: [],
    } as unknown as PageView['dm'],
  }
}

function renderPage(view: PageView, tree?: TreeNode[], scope: ViewerScope = dmScope) {
  const root = createRootRoute({ component: () => <PageDisplay page={view} scope={scope} /> })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  const client = new QueryClient()
  if (tree) client.setQueryData(contentKeys.tree(scope, view.universe.id), tree)
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
}

describe('PageDisplay reveals', () => {
  beforeEach(() => {
    updatePage.mockReset()
    updatePage.mockResolvedValue(page())
    updateRelation.mockReset()
  })

  it('reveals a secret block inside a sheet field in that field, not in the body', async () => {
    const user = userEvent.setup()
    renderPage(page())
    const sealed = (await screen.findByText('in the sheet')).closest('.seal')
    if (!(sealed instanceof HTMLElement)) throw new Error('the sheet block is not sealed')
    await user.click(within(sealed).getByRole('button', { name: 'Reveal to all players' }))

    expect(updatePage).toHaveBeenCalledTimes(1)
    const [, change] = updatePage.mock.calls[0] as [string, Record<string, unknown>]
    expect(change.body).toBeUndefined()
    const sheet = change.sheet as {
      mindHistory: { personalHistory: { value: { content: { attrs: unknown }[] } } }
    }
    expect(sheet.mindHistory.personalHistory.value.content[0]?.attrs).toMatchObject({
      id: 'blk',
      audience: { kind: 'allPlayers' },
    })
  })

  it('shows a region its whole subtree of places, each under its nearest visible ancestor', async () => {
    const region: PageView = {
      ...page(),
      kind: 'region',
      title: 'Sword Coast',
      sheet: { kind: 'region' } as unknown as PageView['sheet'],
      body: null,
      children: [{ id: 'r2', title: 'Waterdeep', slug: 'waterdeep', kind: 'region' }],
    }
    renderPage(region, [
      { id: 'p', title: 'Sword Coast', slug: 'sword-coast', kind: 'region' },
      { id: 'r2', title: 'Waterdeep', slug: 'waterdeep', kind: 'region', parentId: 'p' },
      { id: 's1', title: 'Yawning Portal', slug: 'yawning-portal', kind: 'site', parentId: 'r2' },
    ])
    const list = await screen.findByRole('region', { name: 'Sub-regions and sites' })
    expect(within(list).getByRole('link', { name: 'Waterdeep' })).toBeInTheDocument()
    expect(await within(list).findByRole('link', { name: 'Yawning Portal' })).toBeInTheDocument()
  })

  it('flags relations that a restore left over their limit (ADR-024)', async () => {
    const other = (id: string, title: string) => ({ id, title, slug: id, kind: 'site' as const })
    const relation = (id: string, to: ReturnType<typeof other>) => ({
      id,
      kind: 'bornIn' as const,
      direction: 'outgoing' as const,
      other: to,
      dm: {
        version: 1,
        audience: { kind: 'allPlayers' as const },
        effectiveAudience: { kind: 'allPlayers' as const },
        containerAudience: { kind: 'allPlayers' as const },
        sourcePageId: 'p',
        targetPageId: to.id,
      },
    })
    const view = page()
    renderPage({
      ...view,
      relations: [relation('r1', other('s1', 'Waterdeep')), relation('r2', other('s2', 'Neverwinter'))],
      dm: { ...view.dm, relationConflicts: ['r1', 'r2'] } as PageView['dm'],
    })
    expect(await screen.findByText('2 relationships are over their limit')).toBeInTheDocument()
    expect(screen.getAllByText(/over its limit since a restore/i)).toHaveLength(2)
  })

  it('reveals a hidden relation note in one click, keeping the other notes as stored', async () => {
    const user = userEvent.setup()
    updateRelation.mockResolvedValue(undefined)
    const view = page()
    const notes = {
      reason: { value: 'an old debt', audience: DM_ONLY },
      sharedSecrets: { value: 'the vault' },
      nicknames: { value: 'Sparrow' },
    }
    const hiddenNote = (field: string, excerpt: string) => ({
      kind: 'relationNote',
      id: 'r1',
      slot: { group: 'notes', field },
      excerpt,
      audience: DM_ONLY,
      effectiveAudience: DM_ONLY,
    })
    renderPage({
      ...view,
      relations: [
        {
          id: 'r1',
          kind: 'friendOf',
          direction: 'outgoing',
          other: { id: 'o', title: 'Mirt', slug: 'mirt', kind: 'character' },
          notes,
          dm: {
            version: 4,
            audience: ALL_PLAYERS,
            effectiveAudience: ALL_PLAYERS,
            containerAudience: ALL_PLAYERS,
            sourcePageId: 'p',
            targetPageId: 'o',
          },
        },
      ],
      dm: {
        ...view.dm,
        stillHidden: [hiddenNote('sharedSecrets', 'the vault'), hiddenNote('reason', 'an old debt')],
      } as PageView['dm'],
    })
    const hidden = await screen.findByRole('complementary', { name: 'Still hidden' })
    const item = (excerpt: string) => {
      const found = within(hidden).getByText(excerpt).closest('li')
      if (!found) throw new Error(`no item for ${excerpt}`)
      return found
    }

    // Shared secrets are DM-only by default (ADR-076): revealing sets all players explicitly.
    await user.click(within(item('the vault')).getByRole('button', { name: 'Reveal to all players' }))
    expect(updateRelation).toHaveBeenLastCalledWith('r1', {
      version: 4,
      notes: { ...notes, sharedSecrets: { value: 'the vault', audience: ALL_PLAYERS } },
    })
    // Any other note goes back to the relation's audience.
    await user.click(within(item('an old debt')).getByRole('button', { name: 'Reveal to all players' }))
    expect(updateRelation).toHaveBeenLastCalledWith('r1', {
      version: 4,
      notes: { ...notes, reason: { value: 'an old debt' } },
    })
  })

  it('explains a section a condition narrows instead of offering a reveal that changes nothing', async () => {
    const user = userEvent.setup()
    const view = page()
    // A secret god: the type is DM-only, so the Divine section (which inherits) is too.
    const sheet = {
      kind: 'character',
      quickFacts: { characterType: { value: { key: 'deity' }, audience: DM_ONLY } },
      divine: { tenets: { value: { type: 'doc', content: [paragraph('Storms answer')] } } },
    }
    renderPage({
      ...view,
      body: null,
      sheet: sheet as unknown as PageView['sheet'],
      dm: {
        ...view.dm,
        secretBlocks: [],
        stillHidden: [
          {
            kind: 'section',
            id: 'p',
            slot: { group: 'divine' },
            excerpt: 'Storms answer',
            audience: ALL_PLAYERS,
            effectiveAudience: DM_ONLY,
          },
        ],
      } as PageView['dm'],
    })
    const divine = await screen.findByRole('region', { name: 'Divine' })
    expect(within(divine).getByText('Players see this only if they can see Type.')).toBeInTheDocument()
    expect(within(divine).queryByRole('button', { name: 'Reveal to all players' })).not.toBeInTheDocument()

    // "Still hidden" names the field that narrows it, not the page or universe.
    const hidden = screen.getByRole('complementary', { name: 'Still hidden' })
    expect(within(hidden).getByText('Players see this only if they can see Type.')).toBeInTheDocument()
    expect(within(hidden).queryByText(/the page or universe/i)).not.toBeInTheDocument()

    // The Type field itself is what to reveal.
    const facts = screen.getByRole('complementary', { name: 'Character facts' })
    await user.click(within(facts).getByRole('button', { name: 'Reveal to all players' }))
    const [, change] = updatePage.mock.calls[0] as [string, { sheet: Record<string, unknown> }]
    expect(change.sheet.quickFacts).toEqual({ characterType: { value: { key: 'deity' } } })
  })
})

describe('PageDisplay images (ADR-105)', () => {
  /** A page as a player gets it: no DM tools, no seals. */
  function playerPage(change: Partial<PageView>): PageView {
    return { ...page(), dm: null, body: { type: 'doc', content: [paragraph('Grey eyes.')] }, ...change }
  }

  it('shows a character’s portrait at the top of the infobox, read out by its description', async () => {
    renderPage(
      playerPage({
        sheet: { kind: 'character' } as unknown as PageView['sheet'],
        image: { assetId: 'a1', alt: 'A grey-eyed man in a fur collar' },
      }),
      undefined,
      playerScope,
    )
    // With no quick facts to show, the infobox still holds the portrait.
    const infobox = await screen.findByRole('complementary', { name: 'Character facts' })
    const portrait = within(infobox).getByRole('img', { name: 'A grey-eyed man in a fur collar' })
    expect(portrait).toHaveAttribute('src', '/api/v1/assets/a1/display')
    expect(infobox.firstElementChild).toBe(portrait)
  })

  it('reads the page title for an image without a description', async () => {
    renderPage(playerPage({ image: { assetId: 'a1' } }), undefined, playerScope)
    const infobox = await screen.findByRole('complementary', { name: 'Character facts' })
    expect(within(infobox).getByRole('img', { name: 'Harrow' })).toBeInTheDocument()
  })

  it('shows an article’s cover in the article, where an infobox would be', async () => {
    renderPage(
      playerPage({
        kind: 'generic',
        title: 'The Vale',
        sheet: null,
        image: { assetId: 'a2', alt: null },
      }),
      undefined,
      playerScope,
    )
    const cover = await screen.findByRole('img', { name: 'The Vale' })
    expect(cover).toHaveAttribute('src', '/api/v1/assets/a2/display')
    expect(cover.closest('article')).not.toBeNull()
    expect(screen.queryByRole('complementary')).not.toBeInTheDocument()
  })

  it('shows no image where a page has none', async () => {
    renderPage(playerPage({ kind: 'generic', sheet: null }), undefined, playerScope)
    expect(await screen.findByText('Grey eyes.')).toBeInTheDocument()
    expect(screen.queryByRole('img')).not.toBeInTheDocument()
  })
})

describe('PageDisplay and view as player (ADR-068)', () => {
  const dmMe = { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' as const }

  afterEach(() => setViewAs(null))

  /** The page route: the page for whoever the tab views as, from that viewer's cache entry. */
  function ViewedPage() {
    const scope = useViewerScope()
    // A refetch never answers, so what a save's reply put in the cache stays there to be checked.
    const view = useQuery({
      queryKey: contentKeys.page(scope, 'p'),
      queryFn: () => new Promise<PageView>(() => {}),
    })
    return view.data ? <PageDisplay page={view.data} scope={scope} /> : null
  }

  it('keeps the reply to a save under the DM’s key when the DM switches to a player meanwhile', async () => {
    const user = userEvent.setup()
    const dmKey = contentKeys.page(scopeFor(dmMe, null), 'p')
    const asKey = contentKeys.page(scopeFor(dmMe, 'a'), 'p')
    // What player A sees of the page, already cached from viewing as A earlier.
    const asA: PageView = {
      ...page(),
      dm: null,
      sheet: null,
      body: { type: 'doc', content: [paragraph('A’s view')] },
    }
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
    client.setQueryData(['me'], dmMe)
    client.setQueryData(dmKey, page())
    client.setQueryData(asKey, asA)
    let answer: (view: PageView) => void = () => {}
    updatePage.mockReset()
    const saving = new Promise<PageView>((resolve) => (answer = resolve))
    updatePage.mockReturnValue(saving)
    const router = createRouter({
      routeTree: createRootRoute({ component: ViewedPage }),
      history: createMemoryHistory(),
    })
    render(
      <QueryClientProvider client={client}>
        <RouterProvider router={router} />
      </QueryClientProvider>,
    )

    const sealed = (await screen.findByText('in the body')).closest('.seal')
    if (!(sealed instanceof HTMLElement)) throw new Error('the body block is not sealed')
    await user.click(within(sealed).getByRole('button', { name: 'Reveal to all players' }))
    expect(updatePage).toHaveBeenCalledTimes(1)

    // The DM picks "View as A" in the header while the save is still under way.
    act(() => setViewAs('a'))
    expect(await screen.findByText('A’s view')).toBeInTheDocument()
    const reply = { ...page(), title: 'Harrow, saved' }
    await act(async () => {
      answer(reply)
      await saving
    })

    // The reply is the page as the DM sees it: it goes under the DM's key, never under A's.
    await waitFor(() => expect(client.getQueryData(dmKey)).toEqual(reply))
    expect(client.getQueryData(asKey)).toEqual(asA)
    expect(screen.getByText('A’s view')).toBeInTheDocument()
    expect(screen.queryByText('in the body')).not.toBeInTheDocument()
  })
})

describe('PageDisplay and the page’s place on its maps (ADR-138)', () => {
  const reach = { id: 'm1', title: 'The Ember Reach' }
  const dmMe = { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' as const }

  /** A region listing the Ember Reach map, not marked on it; `dm` as a DM gets it, else as a player. */
  function region(change: Partial<PageView> = {}, dm = true): PageView {
    const base = page()
    return {
      ...base,
      kind: 'region',
      title: 'Grimwood',
      body: null,
      sheet: { kind: 'region', quickFacts: { mainMap: { value: ['m1'] } } } as unknown as PageView['sheet'],
      maps: [reach],
      dm: dm ? base.dm : null,
      ...change,
    }
  }

  /** The page's header: its title, subtitle, summary, tags and place on its maps. */
  async function header(): Promise<HTMLElement> {
    const title = await screen.findByRole('heading', { level: 1, name: 'Grimwood' })
    const element = title.closest('header')
    if (!element) throw new Error('the title is not in a header')
    return element
  }

  it('puts "Show on map" in the header for whoever can see the place', async () => {
    renderPage(
      region({ derived: { areas: [{ map: reach, areaId: 'a1', label: 'Grimwood' }] } }, false),
      undefined,
      playerScope,
    )
    const link = within(await header()).getByRole('link', { name: 'Show on map' })
    expect(link).toHaveAttribute('href', '/maps/m1?area=a1')
    expect(link).toHaveAccessibleDescription('on The Ember Reach')
  })

  it('tells the DM the page isn’t marked yet, with a way to the map editor', async () => {
    renderPage(region())
    expect(await screen.findByText('Not marked on a map yet.')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Mark it on The Ember Reach' })).toHaveAttribute(
      'href',
      '/maps/m1/edit',
    )
    // Without a place, the header opens the listed map.
    expect(within(await header()).getByRole('link', { name: 'Open The Ember Reach' })).toHaveAttribute(
      'href',
      '/maps/m1',
    )
  })

  it('never shows the hint to players', async () => {
    renderPage(region({}, false), undefined, playerScope)
    expect(await screen.findByRole('link', { name: 'Open The Ember Reach' })).toBeInTheDocument()
    expect(screen.queryByText('Not marked on a map yet.')).not.toBeInTheDocument()
  })

  it('hides the hint while the DM views as a player, like every DM tool', async () => {
    // Even a page still carrying the DM's view: under "View as" the scope is the player's.
    renderPage(region(), undefined, scopeFor(dmMe, 'a'))
    expect(await screen.findByRole('link', { name: 'Open The Ember Reach' })).toBeInTheDocument()
    expect(screen.queryByText('Not marked on a map yet.')).not.toBeInTheDocument()
    expect(screen.queryByRole('link', { name: 'Edit' })).not.toBeInTheDocument()
  })

  it('has no hint and no map link when the page names no map', async () => {
    renderPage(region({ sheet: { kind: 'region' } as unknown as PageView['sheet'], maps: [] }))
    expect(await screen.findByRole('link', { name: 'Edit' })).toBeInTheDocument()
    expect(screen.queryByText('Not marked on a map yet.')).not.toBeInTheDocument()
    expect(screen.queryByRole('link', { name: /^Open / })).not.toBeInTheDocument()
  })

  it('has no hint once the page is marked on a map', async () => {
    renderPage(region({ derived: { pins: [{ map: reach, pinId: 'p1', label: 'Grimwood' }] } }))
    expect(within(await header()).getByRole('link', { name: 'Show on map' })).toHaveAttribute(
      'href',
      '/maps/m1?pin=p1',
    )
    expect(screen.queryByText('Not marked on a map yet.')).not.toBeInTheDocument()
  })
})
