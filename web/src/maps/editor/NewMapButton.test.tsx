import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError } from '@/api/client'
import { setViewAs } from '@/api/viewer'

import { dmMap } from './panels/fixtures'
import { NewMapButton } from './NewMapButton'

const createMap = vi.hoisted(() => vi.fn())
vi.mock('@/api/maps', async (original) => ({
  ...(await original<typeof import('@/api/maps')>()),
  createMap,
}))

function renderButton() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  // What the search finds for "Vale": a region, and a character the picker leaves out.
  client.setQueryData(
    ['v', 'dm', 'search', 'Vale', null],
    [
      { id: 'r1', title: 'The Vale', slug: 'the-vale', kind: 'region', universeId: 'u1' },
      { id: 'c1', title: 'Valerie', slug: 'valerie', kind: 'character', universeId: 'u1' },
    ],
  )
  const root = createRootRoute({ component: () => <NewMapButton universeId="u1" /> })
  const router = createRouter({
    routeTree: root,
    history: createMemoryHistory({ initialEntries: ['/maps'] }),
  })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return { router, client }
}

describe('NewMapButton', () => {
  beforeEach(() => {
    createMap.mockReset()
  })
  afterEach(() => setViewAs(null))

  it('creates a map showing a region, then opens its editor', async () => {
    const map = dmMap({ id: 'm9', title: 'Map of the Vale' })
    createMap.mockResolvedValue(map)
    const { router, client } = renderButton()
    await userEvent.click(await screen.findByRole('button', { name: 'New map' }))
    const dialog = screen.getByRole('dialog', { name: 'Create a map' })
    expect(dialog).toHaveTextContent('visible only to DMs until you publish them')
    await userEvent.type(within(dialog).getByRole('textbox', { name: 'Title' }), 'Map of the Vale')
    await userEvent.type(
      within(dialog).getByRole('textbox', { name: 'Region or site it shows (optional)' }),
      'Vale',
    )
    expect(within(dialog).queryByRole('button', { name: /Valerie/ })).toBeNull()
    await userEvent.click(within(dialog).getByRole('button', { name: /The Vale/ }))
    await userEvent.click(within(dialog).getByRole('button', { name: 'Create map' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps/m9/edit'))
    expect(createMap).toHaveBeenCalledWith({
      universeId: 'u1',
      title: 'Map of the Vale',
      depictsPageId: 'r1',
    })
    expect(client.getQueryData(['v', 'dm', 'map', 'm9'])).toEqual(map)
  })

  it('files the new map under the DM’s key, even after a switch to view as player', async () => {
    const map = dmMap({ id: 'm9', title: 'Map of the Vale' })
    let answer: (created: typeof map) => void = () => {}
    const creating = new Promise<typeof map>((resolve) => (answer = resolve))
    createMap.mockReturnValue(creating)
    const { client } = renderButton()
    await userEvent.click(await screen.findByRole('button', { name: 'New map' }))
    await userEvent.type(screen.getByRole('textbox', { name: 'Title' }), 'Map of the Vale')
    await userEvent.click(screen.getByRole('button', { name: 'Create map' }))
    expect(createMap).toHaveBeenCalledTimes(1)

    // The DM picks "View as Mira" in the header while the map is being created.
    act(() => setViewAs('mira'))
    await act(async () => {
      answer(map)
      await creating
    })
    await waitFor(() => expect(client.getQueryData(['v', 'dm', 'map', 'm9'])).toEqual(map))
    expect(client.getQueryData(['v', 'as:mira', 'map', 'm9'])).toBeUndefined()
  })

  it('asks for a title first', async () => {
    renderButton()
    await userEvent.click(await screen.findByRole('button', { name: 'New map' }))
    await userEvent.click(screen.getByRole('button', { name: 'Create map' }))
    expect(screen.getByText('Give the map a title.')).toBeInTheDocument()
    expect(screen.getByRole('textbox', { name: 'Title' })).toHaveFocus()
    expect(createMap).not.toHaveBeenCalled()
  })

  it('shows the server’s error by its code', async () => {
    createMap.mockRejectedValue(new ApiRequestError(422, 'invalid_title', 'Bad title', 'title'))
    renderButton()
    await userEvent.click(await screen.findByRole('button', { name: 'New map' }))
    await userEvent.type(screen.getByRole('textbox', { name: 'Title' }), 'x')
    await userEvent.click(screen.getByRole('button', { name: 'Create map' }))
    expect(await screen.findByText('Titles are 1–200 characters.')).toBeInTheDocument()
    expect(screen.getByRole('textbox', { name: 'Title' })).toHaveFocus()
  })
})
