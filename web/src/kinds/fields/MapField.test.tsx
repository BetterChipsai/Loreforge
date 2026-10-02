import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { type ReactNode, useState } from 'react'
import { describe, expect, it } from 'vitest'

import type { PageView } from '@/api/content'
import { mapKeys, type MapSummary } from '@/api/maps'
import { scopeFor } from '@/api/viewer'

import { type FieldMeta, kindMeta } from '../meta'
import { SheetView } from '../SheetView'
import { FieldInput } from './FieldInput'
import { FieldValue } from './FieldValue'

const env = {
  players: [],
  names: new Map<string, string>(),
  pageEffective: undefined,
  mentionStatus: new Map(),
}
const dm = { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' as const }

function mainMap(kind: 'region' | 'site'): FieldMeta {
  const field = kindMeta(kind)
    .groups.flatMap((group) => group.fields)
    .find((candidate) => candidate.key === 'mainMap')
  if (!field) throw new Error(`no main map on ${kind}`)
  return field
}

function withRouter(node: ReactNode) {
  const root = createRootRoute({ component: () => node })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  render(<RouterProvider router={router} />)
}

describe('a map field in read mode', () => {
  const maps = new Map([['m1', 'Map of the Vale']])

  it('links to the map, titled from the page’s maps', async () => {
    withRouter(
      <FieldValue
        kind="region"
        field={mainMap('region')}
        value="m1"
        context={{ mentions: [] }}
        accounts={new Map()}
        maps={maps}
      />,
    )
    expect(await screen.findByRole('link', { name: 'Map of the Vale' })).toHaveAttribute('href', '/maps/m1')
  })

  it('tells a DM when the stored map is gone', async () => {
    withRouter(
      <>
        <p>Main map:</p>
        <FieldValue
          kind="site"
          field={mainMap('site')}
          value="m-gone"
          context={{ mentions: [] }}
          accounts={new Map()}
          maps={maps}
          isDm
        />
      </>,
    )
    expect(await screen.findByText('Map unavailable')).toBeInTheDocument()
    expect(screen.queryByRole('link')).not.toBeInTheDocument()
  })

  it('shows players nothing for a map they don’t have', async () => {
    withRouter(
      <>
        <p>Main map:</p>
        <FieldValue
          kind="site"
          field={mainMap('site')}
          value="m-gone"
          context={{ mentions: [] }}
          accounts={new Map()}
          maps={maps}
        />
      </>,
    )
    await screen.findByText('Main map:')
    expect(screen.queryByText('Map unavailable')).not.toBeInTheDocument()
  })

  it('appears in a region’s infobox, titled from the page view', async () => {
    const page: PageView = {
      id: 'r1',
      universe: { id: 'u', name: 'U' },
      kind: 'region',
      title: 'The Vale',
      slug: 'the-vale',
      sheet: { kind: 'region', quickFacts: { mainMap: { value: 'm1' } } } as unknown as PageView['sheet'],
      maps: [{ id: 'm1', title: 'Map of the Vale' }],
    }
    withRouter(<SheetView page={page} context={{ mentions: [] }} part="infobox" />)
    const infobox = await screen.findByRole('complementary')
    expect(within(infobox).getByRole('link', { name: 'Map of the Vale' })).toHaveAttribute('href', '/maps/m1')
  })
})

describe('a map field in edit mode', () => {
  function renderInput(initial: string | undefined, maps: MapSummary[] | undefined, universeId = 'u') {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
    client.setQueryData(['me'], dm)
    if (maps) client.setQueryData(mapKeys.list(scopeFor(dm, null), universeId), maps)
    const changes: unknown[] = []
    function Harness() {
      const [value, setValue] = useState<unknown>(initial)
      return (
        <>
          <span id="label">Main map</span>
          <FieldInput
            kind="site"
            field={mainMap('site')}
            value={value}
            onChange={(next) => {
              changes.push(next)
              setValue(next)
            }}
            labelledBy="label"
            players={[]}
            env={env}
            onQuickCreate={() => Promise.reject(new Error('not in this test'))}
            universeId={universeId}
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

  it('offers the universe’s maps and "None", storing the map’s id', async () => {
    const user = userEvent.setup()
    const changes = renderInput(undefined, [
      { id: 'm1', title: 'Map of the Vale' },
      { id: 'm2', title: 'Old tower' },
    ])
    const select = screen.getByRole('combobox', { name: 'Main map' })
    await screen.findByRole('option', { name: 'Old tower' })
    expect(
      within(select)
        .getAllByRole('option')
        .map((option) => option.textContent),
    ).toEqual(['None', 'Map of the Vale', 'Old tower'])

    await user.selectOptions(select, 'Old tower')
    expect(changes.at(-1)).toBe('m2')
    await user.selectOptions(select, 'None')
    expect(changes.at(-1)).toBeUndefined()
  })

  it('keeps a stored map that is gone, marked unavailable', async () => {
    renderInput('m-gone', [{ id: 'm1', title: 'Map of the Vale' }])
    const select = screen.getByRole('combobox', { name: 'Main map' })
    expect(await within(select).findByRole('option', { name: 'Map unavailable' })).toBeInTheDocument()
    expect(select).toHaveValue('m-gone')
  })

  it('says how to get a map when the universe has none', async () => {
    renderInput(undefined, [])
    expect(
      await screen.findByText('This universe has no maps yet. Create one under Maps, then choose it here.'),
    ).toBeInTheDocument()
    expect(screen.getByRole('combobox', { name: 'Main map' })).toHaveAccessibleDescription(
      'This universe has no maps yet. Create one under Maps, then choose it here.',
    )
  })
})
