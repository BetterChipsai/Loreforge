import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { type ReactNode, useState } from 'react'
import { describe, expect, it, vi } from 'vitest'

import { fetchClient } from '@/api/client'
import type { PageView } from '@/api/content'
import { mapKeys, type MapSummary, type MapView } from '@/api/maps'
import type { User } from '@/api/users'
import { scopeFor } from '@/api/viewer'

import { type FieldMeta, kindMeta } from '../meta'
import { SheetView } from '../SheetView'
import { FieldInput } from './FieldInput'
import { FieldValue } from './FieldValue'
import type { MapNames } from './values'

const env = {
  players: [],
  names: new Map<string, string>(),
  pageEffective: undefined,
  mentionStatus: new Map(),
}
const dm = { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' as const }
const mira = { id: 'p1', displayName: 'Mira', role: 'player', active: true } as User

function mapsField(kind: 'region' | 'site'): FieldMeta {
  const field = kindMeta(kind)
    .groups.flatMap((group) => group.fields)
    .find((candidate) => candidate.key === 'mainMap')
  if (!field) throw new Error(`no maps field on ${kind}`)
  return field
}

function withRouter(node: ReactNode) {
  const root = createRootRoute({ component: () => node })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  render(<RouterProvider router={router} />)
}

type Derived = NonNullable<PageView['derived']>

/** A region listing `ids` in its maps field, as a viewer gets it. */
function region(ids: string[], maps: { id: string; title: string }[], derived?: Derived): PageView {
  return {
    id: 'r1',
    universe: { id: 'u', name: 'U' },
    kind: 'region',
    title: 'The Vale',
    slug: 'the-vale',
    sheet: { kind: 'region', quickFacts: { mainMap: { value: ids } } } as unknown as PageView['sheet'],
    maps,
    ...(derived ? { derived } : {}),
  }
}

describe('a maps field in read mode', () => {
  const maps: MapNames = new Map([
    ['m1', 'Map of the Vale'],
    ['m2', 'Abbey floor plan'],
  ])

  it('links to one map, titled from the page’s maps', async () => {
    withRouter(
      <FieldValue
        kind="region"
        field={mapsField('region')}
        value={['m1']}
        context={{ mentions: [] }}
        accounts={new Map()}
        maps={maps}
      />,
    )
    expect(await screen.findByRole('link', { name: 'Map of the Vale' })).toHaveAttribute('href', '/maps/m1')
    expect(screen.queryByRole('list')).not.toBeInTheDocument()
  })

  it('lists several maps in the DM’s order, not by title', async () => {
    withRouter(
      <FieldValue
        kind="region"
        field={mapsField('region')}
        value={['m1', 'm2']}
        context={{ mentions: [] }}
        accounts={new Map()}
        maps={maps}
      />,
    )
    const list = await screen.findByRole('list')
    expect(
      within(list)
        .getAllByRole('link')
        .map((link) => link.textContent),
    ).toEqual(['Map of the Vale', 'Abbey floor plan'])
  })

  it('tells a DM when a listed map is gone', async () => {
    withRouter(
      <FieldValue
        kind="site"
        field={mapsField('site')}
        value={['m1', 'm-gone']}
        context={{ mentions: [] }}
        accounts={new Map()}
        maps={maps}
        isDm
      />,
    )
    const items = within(await screen.findByRole('list')).getAllByRole('listitem')
    expect(items.map((item) => item.textContent)).toEqual(['Map of the Vale', 'Map unavailable'])
  })

  it('shows players nothing for a map they don’t have', async () => {
    withRouter(
      <>
        <p>Maps:</p>
        <FieldValue
          kind="site"
          field={mapsField('site')}
          value={['m-gone']}
          context={{ mentions: [] }}
          accounts={new Map()}
          maps={maps}
        />
      </>,
    )
    await screen.findByText('Maps:')
    expect(screen.queryByText('Map unavailable')).not.toBeInTheDocument()
  })

  it('appears in a region’s infobox as “Maps”, titled from the page view', async () => {
    withRouter(
      <SheetView
        page={region(['m1'], [{ id: 'm1', title: 'Map of the Vale' }])}
        context={{ mentions: [] }}
        part="infobox"
      />,
    )
    const infobox = await screen.findByRole('complementary')
    expect(within(infobox).getByRole('term')).toHaveTextContent('Maps')
    expect(within(infobox).getByRole('link', { name: 'Map of the Vale' })).toHaveAttribute('href', '/maps/m1')
  })

  it('opens each map on the page’s own area there, before its pin', async () => {
    const page = region(
      ['m1', 'm2', 'm3'],
      [
        { id: 'm1', title: 'Map of the Vale' },
        { id: 'm2', title: 'Trade roads' },
        { id: 'm3', title: 'Old empire' },
      ],
      {
        pins: [
          { map: { id: 'm1', title: 'Map of the Vale' }, pinId: 'p1', label: 'Vale' },
          { map: { id: 'm2', title: 'Trade roads' }, pinId: 'p2', label: 'A vale' },
        ],
        areas: [{ map: { id: 'm2', title: 'Trade roads' }, areaId: 'a2', label: 'The Vale' }],
      },
    )
    withRouter(<SheetView page={page} context={{ mentions: [] }} part="infobox" />)
    const infobox = await screen.findByRole('complementary')
    expect(
      within(infobox)
        .getAllByRole('link')
        .map((link) => link.getAttribute('href')),
    ).toEqual(['/maps/m1?pin=p1', '/maps/m2?area=a2', '/maps/m3'])
  })

  it('opens a map that depicts the page as it is', async () => {
    const page = region(['m1'], [{ id: 'm1', title: 'Map of the Vale' }], {
      maps: [{ id: 'm1', title: 'Map of the Vale' }],
      areas: [{ map: { id: 'm1', title: 'Map of the Vale' }, areaId: 'a1', label: 'The Vale' }],
    })
    withRouter(<SheetView page={page} context={{ mentions: [] }} part="infobox" />)
    const infobox = await screen.findByRole('complementary')
    expect(within(infobox).getByRole('link', { name: 'Map of the Vale' })).toHaveAttribute('href', '/maps/m1')
  })
})

describe('a maps field in edit mode', () => {
  const vale: MapSummary = { id: 'm1', title: 'Map of the Vale' }
  const tower: MapSummary = { id: 'm2', title: 'Old tower' }
  const abbey: MapSummary = { id: 'm3', title: 'Abbey' }

  function renderInput(
    initial: string[] | undefined,
    maps: MapSummary[] | undefined,
    { mapNames, elsewhere = [] }: { mapNames?: MapNames; elsewhere?: MapView[] } = {},
  ) {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
    client.setQueryData(['me'], dm)
    if (maps) client.setQueryData(mapKeys.list(scopeFor(dm, null), 'u'), maps)
    for (const map of elsewhere) client.setQueryData(mapKeys.map(scopeFor(dm, null), map.id), map)
    const changes: unknown[] = []
    function Harness() {
      const [value, setValue] = useState<unknown>(initial)
      return (
        <>
          <span id="label">Maps</span>
          <FieldInput
            kind="site"
            field={mapsField('site')}
            value={value}
            onChange={(next) => {
              changes.push(next)
              setValue(next)
            }}
            labelledBy="label"
            players={[mira]}
            env={env}
            onQuickCreate={() => Promise.reject(new Error('not in this test'))}
            universeId="u"
            mapNames={mapNames}
          />
        </>
      )
    }
    render(
      <QueryClientProvider client={client}>
        <Harness />
      </QueryClientProvider>,
    )
    return changes
  }

  const picker = () => screen.getByRole('combobox', { name: 'Maps Map to add' })
  const addButton = () => screen.getByRole('button', { name: 'Add map' })
  const rows = () =>
    within(screen.getByRole('list', { name: 'Maps' }))
      .getAllByRole('listitem')
      .map((row) => row.firstElementChild?.firstElementChild?.textContent)

  it('takes up to ten maps of the page’s universe', () => {
    expect(mapsField('region')).toMatchObject({ type: 'maps', max: 10 })
    expect(mapsField('site')).toMatchObject({ type: 'maps', max: 10 })
  })

  it('adds the picked map only with “Add map”, never on the pick alone', async () => {
    const user = userEvent.setup()
    const changes = renderInput(undefined, [vale, tower, abbey])
    await within(picker()).findByRole('option', { name: 'Abbey' })
    expect(
      within(picker())
        .getAllByRole('option')
        .map((option) => option.textContent),
    ).toEqual(['Map of the Vale', 'Old tower', 'Abbey'])

    // Arrow keys on a closed select change it in browsers, firing `change` at each step.
    picker().focus()
    await user.keyboard('{ArrowDown}{ArrowDown}')
    fireEvent.change(picker(), { target: { value: 'm2' } })
    fireEvent.change(picker(), { target: { value: 'm3' } })
    await user.selectOptions(picker(), 'Old tower')
    await user.selectOptions(picker(), 'Abbey')
    expect(changes).toEqual([])

    await user.click(addButton())
    expect(changes).toEqual([['m3']])
    expect(rows()).toEqual(['Abbey'])
    // One map is just the map; "Main map" marks the first of several.
    expect(screen.queryByText('Main map')).not.toBeInTheDocument()
    // A listed map is no longer offered; the next one is picked.
    expect(
      within(picker())
        .getAllByRole('option')
        .map((option) => option.textContent),
    ).toEqual(['Map of the Vale', 'Old tower'])
    await user.click(addButton())
    expect(changes.at(-1)).toEqual(['m3', 'm1'])
    expect(
      within(screen.getAllByRole('listitem')[0] as HTMLElement).getByText('Main map'),
    ).toBeInTheDocument()
  })

  it('lists the maps in the DM’s order and marks the first as the main map', () => {
    renderInput(['m2', 'm1'], [vale, tower])
    expect(rows()).toEqual(['Old tower', 'Map of the Vale'])
    const [first, second] = within(screen.getByRole('list', { name: 'Maps' })).getAllByRole('listitem')
    expect(first).toHaveTextContent('Main map')
    expect(second).not.toHaveTextContent('Main map')
  })

  it('moves a map up and down, keeping focus on its buttons', async () => {
    const user = userEvent.setup()
    const changes = renderInput(['m1', 'm2', 'm3'], [vale, tower, abbey])
    await user.click(screen.getByRole('button', { name: 'Move Old tower up' }))
    expect(changes.at(-1)).toEqual(['m2', 'm1', 'm3'])
    expect(rows()).toEqual(['Old tower', 'Map of the Vale', 'Abbey'])
    // At the top its "up" does nothing more, so focus is on "down".
    expect(screen.getByRole('button', { name: 'Move Old tower down' })).toHaveFocus()

    await user.keyboard('{Enter}')
    await user.keyboard('{Enter}')
    expect(changes.at(-1)).toEqual(['m1', 'm3', 'm2'])
    expect(screen.getByRole('button', { name: 'Move Old tower up' })).toHaveFocus()
    // The new first map is the main map.
    expect(
      within(screen.getAllByRole('listitem')[0] as HTMLElement).getByText('Main map'),
    ).toBeInTheDocument()
  })

  it('removes a map, focusing the picker, and the last one empties the field', async () => {
    const user = userEvent.setup()
    const changes = renderInput(['m1', 'm2'], [vale, tower])
    await user.click(await screen.findByRole('button', { name: 'Remove Map of the Vale' }))
    expect(changes.at(-1)).toEqual(['m2'])
    expect(picker()).toHaveFocus()
    expect(within(picker()).getByRole('option', { name: 'Map of the Vale' })).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Remove Old tower' }))
    expect(changes.at(-1)).toBeUndefined()
    expect(screen.queryByRole('list', { name: 'Maps' })).not.toBeInTheDocument()
    expect(picker()).toHaveFocus()
  })

  it('keeps a listed map that is gone, marked unavailable, until it is removed', async () => {
    const user = userEvent.setup()
    const changes = renderInput(['m1', 'm-gone'], [vale])
    expect(await screen.findByText('Map unavailable')).toBeInTheDocument()
    expect(rows()).toEqual(['Map of the Vale', 'Map unavailable'])
    await user.click(screen.getByRole('button', { name: 'Remove Map unavailable' }))
    expect(changes.at(-1)).toEqual(['m1'])
    // Nothing is left to add, so focus goes to the button, which says why it can't.
    expect(addButton()).toHaveFocus()
    expect(addButton()).toHaveAttribute('aria-disabled', 'true')
    expect(addButton()).toHaveAccessibleDescription('Every map of this universe is listed.')
    expect(picker()).toBeDisabled()
    expect(picker()).toHaveAccessibleDescription('Every map of this universe is listed.')
  })

  it('names a listed map of another universe from the page’s maps, and seals it from the map', async () => {
    const far = {
      id: 'm-far',
      universe: { id: 'far', name: 'Far' },
      title: 'Far isles',
      dm: { audience: { kind: 'allPlayers' }, effectiveAudience: { kind: 'dm' } },
    } as MapView
    renderInput(['m1', 'm-far'], [vale, tower], {
      mapNames: new Map([['m-far', 'Far isles']]),
      elsewhere: [far],
    })
    await within(picker()).findByRole('option', { name: 'Old tower' })
    expect(rows()).toEqual(['Map of the Vale', 'Far isles'])
    expect(screen.queryByText('Map unavailable')).not.toBeInTheDocument()
    // Its universe is DM-only, so players don't see it, whatever the map's own audience.
    const [, farRow] = screen.getAllByRole('listitem')
    expect(farRow).toHaveTextContent('Effectively: DM only')
  })

  it('says it is loading the maps while it can’t add yet', () => {
    const get = vi.spyOn(fetchClient, 'GET').mockReturnValue(new Promise(() => undefined))
    try {
      renderInput(undefined, undefined)
      expect(addButton()).toHaveAttribute('aria-disabled', 'true')
      expect(addButton()).toHaveAccessibleDescription('Loading maps…')
    } finally {
      get.mockRestore()
    }
  })

  it('seals each map not every player sees', async () => {
    renderInput(
      ['m1', 'm2', 'm3'],
      [
        { ...vale, dm: { audience: { kind: 'allPlayers' }, effectiveAudience: { kind: 'allPlayers' } } },
        { ...tower, dm: { audience: { kind: 'dm' }, effectiveAudience: { kind: 'dm' } } },
        {
          ...abbey,
          dm: {
            audience: { kind: 'players', players: ['p1'] },
            effectiveAudience: { kind: 'players', players: ['p1'] },
          },
        },
      ],
    )
    const [open, secret, shared] = await screen.findAllByRole('listitem')
    expect(open).not.toHaveTextContent('Visible to')
    expect(secret).toHaveTextContent('Visible to DM only')
    expect(shared).toHaveTextContent('Visible to Mira')
  })

  it('is full at ten maps, and says so', async () => {
    const user = userEvent.setup()
    const universe = Array.from({ length: 11 }, (_, index) => ({ id: `m${index}`, title: `Map ${index}` }))
    const changes = renderInput(
      universe.slice(0, 9).map((map) => map.id),
      universe,
    )
    await within(picker()).findByRole('option', { name: 'Map 9' })
    await user.click(addButton())
    expect(changes.at(-1)).toHaveLength(10)
    // Focus stays on the button, which now says it can't add more.
    expect(addButton()).toHaveFocus()
    expect(addButton()).toHaveAttribute('aria-disabled', 'true')
    expect(addButton()).toHaveAccessibleDescription('You can list up to 10 maps.')
    expect(picker()).toBeDisabled()
    expect(picker()).toHaveAccessibleDescription('You can list up to 10 maps.')
    await user.click(addButton())
    expect(changes).toHaveLength(1)
  })

  it('says how to get a map when the universe has none', async () => {
    renderInput(undefined, [])
    expect(
      await screen.findByText('This universe has no maps yet. Create one under Maps, then choose it here.'),
    ).toBeInTheDocument()
    expect(picker()).toHaveAccessibleDescription(
      'This universe has no maps yet. Create one under Maps, then choose it here.',
    )
    expect(picker()).toBeDisabled()
    expect(addButton()).toHaveAttribute('aria-disabled', 'true')
  })
})
