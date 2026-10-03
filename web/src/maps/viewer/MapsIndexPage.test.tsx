import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'

import { contentKeys } from '@/api/content'
import { mapKeys, type MapSummary } from '@/api/maps'
import { scopeFor } from '@/api/viewer'

import { image } from './fixtures'
import { MapsIndexPage } from './MapsIndexPage'

vi.mock('@/maps/editor/NewMapButton', () => ({
  NewMapButton: ({ universeId }: { universeId: string }) => (
    <button type="button" data-universe={universeId}>
      New map
    </button>
  ),
}))

const DM_ONLY = { kind: 'dm' } as const
const ALL_PLAYERS = { kind: 'allPlayers' } as const

function renderList(maps: MapSummary[], role: 'dm' | 'player' = 'player') {
  const me = { id: role === 'dm' ? 'dm' : 'a', username: role, displayName: role, role }
  const scope = scopeFor(me, null)
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], me)
  client.setQueryData(['users'], [])
  client.setQueryData(contentKeys.universes(scope), [{ id: 'u', name: 'The Vale' }])
  client.setQueryData(mapKeys.list(scope, 'u'), maps)
  const root = createRootRoute({ component: MapsIndexPage })
  const router = createRouter({
    routeTree: root,
    history: createMemoryHistory({ initialEntries: ['/maps'] }),
  })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
}

const vale: MapSummary = {
  id: 'm1',
  title: 'Map of the Vale',
  image,
  depicts: { id: 'r1', title: 'The Vale', slug: 'the-vale', kind: 'region' },
}
const tower: MapSummary = { id: 'm2', title: 'Old tower' }

describe('the maps list', () => {
  it('lists the universe’s maps with their thumbnails and what they show', async () => {
    renderList([vale, tower])
    expect(await screen.findByRole('heading', { level: 1, name: 'Maps' })).toBeInTheDocument()
    expect(screen.getByText('The maps of The Vale')).toBeInTheDocument()

    const [first, second] = screen.getAllByRole('listitem')
    if (!first || !second) throw new Error('expected two maps')
    expect(within(first).getByRole('link', { name: 'Map of the Vale' })).toHaveAttribute('href', '/maps/m1')
    // The thumbnail is decorative: the title says what it is.
    const thumbnail = first.querySelector('img')
    expect(thumbnail).toHaveAttribute('src', '/api/v1/map-images/img-base/thumb')
    expect(thumbnail).toHaveAttribute('alt', '')
    expect(first).toHaveTextContent('Shows The Vale')
    expect(within(first).getByRole('link', { name: 'The Vale' })).toHaveAttribute('href', '/p/r1/the-vale')

    expect(within(second).getByRole('link', { name: 'Old tower' })).toHaveAttribute('href', '/maps/m2')
    expect(second.querySelector('img')).toBeNull()
    expect(screen.queryByRole('button', { name: 'New map' })).not.toBeInTheDocument()
  })

  it('gives DMs a new-map button and seals maps not every player can see', async () => {
    renderList(
      [
        { ...vale, dm: { audience: ALL_PLAYERS, effectiveAudience: ALL_PLAYERS } },
        { ...tower, dm: { audience: DM_ONLY, effectiveAudience: DM_ONLY } },
      ],
      'dm',
    )
    expect(await screen.findByRole('button', { name: 'New map' })).toHaveAttribute('data-universe', 'u')
    const [first, second] = screen.getAllByRole('listitem')
    if (!first || !second) throw new Error('expected two maps')
    expect(first).not.toHaveTextContent('Visible to')
    expect(second).toHaveTextContent('Visible to DM only')
  })

  it('shows the title of the page a map shows as text, never as markup (INV-7)', async () => {
    const title =
      'A <page href="https://evil.example" to="https://evil.example" title="injected">second link</page> <strong>b</strong>'
    renderList([{ ...vale, depicts: { ...vale.depicts!, title } }])
    const item = await screen.findByRole('listitem')
    // The map's own link and the depicted page's: nothing the title brings along.
    const links = within(item).getAllByRole('link')
    expect(links.map((link) => link.getAttribute('href'))).toEqual(['/maps/m1', '/p/r1/the-vale'])
    expect(links[1]).toHaveTextContent(title)
    expect(item).toHaveTextContent(`Shows ${title}`)
    expect(item.querySelector('[title="injected"], strong')).toBeNull()
  })

  it('invites a DM to create the first map', async () => {
    renderList([], 'dm')
    expect(
      await screen.findByText(
        'No maps yet. Create the first one, then pin the places your players will visit.',
      ),
    ).toBeInTheDocument()
  })

  it('tells players when nothing has been shared yet', async () => {
    renderList([])
    expect(await screen.findByText('No maps have been shared with you yet.')).toBeInTheDocument()
  })
})
