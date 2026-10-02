import '@/i18n'

import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { PageView } from '@/api/content'

import { DerivedLists } from './DerivedLists'

function renderLists(page: PageView) {
  const root = createRootRoute({
    component: () => (
      <>
        <h1>{page.title}</h1>
        <DerivedLists page={page} />
      </>
    ),
  })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  render(<RouterProvider router={router} />)
}

function site(derived: PageView['derived']): PageView {
  return {
    id: 'p',
    universe: { id: 'u', name: 'U' },
    kind: 'site',
    title: 'Ravenhold',
    slug: 'ravenhold',
    derived,
  }
}

describe('derived map lists (SPEC §8)', () => {
  it('lists the maps showing the page', async () => {
    renderLists(
      site({
        maps: [
          { id: 'm1', title: 'Ravenhold keep' },
          { id: 'm2', title: 'The Vale' },
        ],
      }),
    )
    const section = await screen.findByRole('region', { name: 'Maps' })
    expect(within(section).getByRole('link', { name: 'Ravenhold keep' })).toHaveAttribute('href', '/maps/m1')
    expect(within(section).getByRole('link', { name: 'The Vale' })).toHaveAttribute('href', '/maps/m2')
  })

  it('lists the pins linking here, each with a way to see it on its map', async () => {
    renderLists(
      site({
        pins: [
          { map: { id: 'm2', title: 'The Vale' }, pinId: 'pin-1', label: 'Ravenhold' },
          { map: { id: 'm3', title: 'Trade roads' }, pinId: 'pin-2', label: 'Keep' },
        ],
      }),
    )
    const section = await screen.findByRole('region', { name: 'On maps' })
    const [first, second] = within(section).getAllByRole('listitem')
    if (!first || !second) throw new Error('expected two pins')
    expect(first).toHaveTextContent('Ravenhold on The Vale')
    const show = within(first).getByRole('link', { name: 'Show on map' })
    expect(show).toHaveAttribute('href', '/maps/m2?pin=pin-1')
    // The repeated link text is told apart by the row it sits in.
    expect(show).toHaveAccessibleDescription('Ravenhold on The Vale')
    expect(within(second).getByRole('link', { name: 'Show on map' })).toHaveAttribute(
      'href',
      '/maps/m3?pin=pin-2',
    )
  })

  it('shows neither list when the viewer can see no maps or pins for the page', async () => {
    renderLists(site({ maps: [], pins: [] }))
    await screen.findByRole('heading', { name: 'Ravenhold' })
    expect(screen.queryByRole('region', { name: 'Maps' })).not.toBeInTheDocument()
    expect(screen.queryByRole('region', { name: 'On maps' })).not.toBeInTheDocument()
  })
})
