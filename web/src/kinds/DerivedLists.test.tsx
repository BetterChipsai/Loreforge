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

  it('lists the areas linking here with the pins, in one list by map and label', async () => {
    renderLists(
      site({
        pins: [
          { map: { id: 'm2', title: 'The Vale' }, pinId: 'pin-1', label: 'Ravenhold' },
          { map: { id: 'm3', title: 'Trade roads' }, pinId: 'pin-2', label: 'Keep' },
        ],
        areas: [
          { map: { id: 'm2', title: 'The Vale' }, areaId: 'area-1', label: 'Ravenhold fields' },
          { map: { id: 'm1', title: 'Ember Reach' }, areaId: 'area-2', label: 'Ravenhold' },
        ],
      }),
    )
    const section = await screen.findByRole('region', { name: 'On maps' })
    const rows = within(section).getAllByRole('listitem')
    expect(rows.map((row) => row.firstChild?.textContent)).toEqual([
      'Ravenhold (area) on Ember Reach',
      'Ravenhold on The Vale',
      'Ravenhold fields (area) on The Vale',
      'Keep on Trade roads',
    ])
    const links = rows.map((row) => within(row).getByRole('link', { name: 'Show on map' }))
    expect(links.map((link) => link.getAttribute('href'))).toEqual([
      '/maps/m1?area=area-2',
      '/maps/m2?pin=pin-1',
      '/maps/m2?area=area-1',
      '/maps/m3?pin=pin-2',
    ])
    expect(links[0]).toHaveAccessibleDescription('Ravenhold (area) on Ember Reach')
    expect(links[2]).toHaveAccessibleDescription('Ravenhold fields (area) on The Vale')
  })

  it('tells a pin and an area for the same place on the same map apart', async () => {
    const reach = { id: 'm1', title: 'Ember Reach' }
    renderLists(
      site({
        pins: [{ map: reach, pinId: 'pin-1', label: 'Port Emberly' }],
        areas: [{ map: reach, areaId: 'area-1', label: 'Port Emberly' }],
      }),
    )
    const section = await screen.findByRole('region', { name: 'On maps' })
    const links = within(section).getAllByRole('link', { name: 'Show on map' })
    expect(links).toHaveLength(2)
    // Areas first in a tie; each row, and so each link's description, says which it shows.
    expect(links[0]).toHaveAttribute('href', '/maps/m1?area=area-1')
    expect(links[0]).toHaveAccessibleDescription('Port Emberly (area) on Ember Reach')
    expect(links[1]).toHaveAttribute('href', '/maps/m1?pin=pin-1')
    expect(links[1]).toHaveAccessibleDescription('Port Emberly on Ember Reach')
  })

  it('lists areas when no pin links here', async () => {
    renderLists(
      site({ areas: [{ map: { id: 'm1', title: 'Ember Reach' }, areaId: 'area-2', label: 'Witchwood' }] }),
    )
    const section = await screen.findByRole('region', { name: 'On maps' })
    expect(within(section).getByRole('listitem')).toHaveTextContent('Witchwood (area) on Ember Reach')
    expect(within(section).getByRole('link', { name: 'Show on map' })).toHaveAttribute(
      'href',
      '/maps/m1?area=area-2',
    )
  })

  it('shows neither list when the viewer can see no maps, pins or areas for the page', async () => {
    renderLists(site({ maps: [], pins: [], areas: [] }))
    await screen.findByRole('heading', { name: 'Ravenhold' })
    expect(screen.queryByRole('region', { name: 'Maps' })).not.toBeInTheDocument()
    expect(screen.queryByRole('region', { name: 'On maps' })).not.toBeInTheDocument()
  })

  it('shows neither list without derived lists', async () => {
    renderLists(site(undefined))
    await screen.findByRole('heading', { name: 'Ravenhold' })
    expect(screen.queryByRole('region', { name: 'Maps' })).not.toBeInTheDocument()
    expect(screen.queryByRole('region', { name: 'On maps' })).not.toBeInTheDocument()
  })
})
