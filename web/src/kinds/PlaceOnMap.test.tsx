import '@/i18n'

import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it } from 'vitest'

import type { PageView } from '@/api/content'

import { NotMarkedHint, PlaceOnMap } from './PlaceOnMap'

type Derived = NonNullable<PageView['derived']>

function withRouter(node: ReactNode) {
  const root = createRootRoute({ component: () => node })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  render(<RouterProvider router={router} />)
}

/** A page of `kind` listing `ids` in its maps field (regions and sites), as one viewer gets it. */
function page(
  kind: PageView['kind'],
  ids: string[] | undefined,
  maps: { id: string; title: string }[],
  derived?: Derived,
): PageView {
  return {
    id: 'r1',
    universe: { id: 'u', name: 'U' },
    kind,
    title: 'Grimwood',
    slug: 'grimwood',
    sheet: (ids
      ? { kind, quickFacts: { mainMap: { value: ids } } }
      : { kind }) as unknown as PageView['sheet'],
    maps,
    ...(derived ? { derived } : {}),
  }
}

const reach = { id: 'm1', title: 'The Ember Reach' }
const wood = { id: 'm2', title: 'Grimwood trails' }

describe('PlaceOnMap (ADR-138)', () => {
  it('shows the page’s area on the map, described by the map’s title', async () => {
    withRouter(
      <PlaceOnMap
        page={page('region', ['m1'], [reach], {
          areas: [{ map: reach, areaId: 'a1', label: 'Grimwood' }],
          pins: [{ map: reach, pinId: 'p1', label: 'Grimwood' }],
        })}
      />,
    )
    const link = await screen.findByRole('link', { name: 'Show on map' })
    expect(link).toHaveAttribute('href', '/maps/m1?area=a1')
    expect(link).toHaveAccessibleDescription('on The Ember Reach')
  })

  it('shows a pin for any kind of page, without a maps field', async () => {
    withRouter(
      <PlaceOnMap
        page={page('character', undefined, [], { pins: [{ map: reach, pinId: 'p1', label: 'Mira' }] })}
      />,
    )
    expect(await screen.findByRole('link', { name: 'Show on map' })).toHaveAttribute(
      'href',
      '/maps/m1?pin=p1',
    )
  })

  it('opens the first listed map when the page isn’t marked on any', async () => {
    withRouter(<PlaceOnMap page={page('site', ['m2', 'm1'], [reach, wood])} />)
    const link = await screen.findByRole('link', { name: 'Open Grimwood trails' })
    expect(link).toHaveAttribute('href', '/maps/m2')
    expect(screen.queryByRole('link', { name: 'Show on map' })).not.toBeInTheDocument()
  })

  it('opens a map depicting the page as it is, ignoring the places on it', async () => {
    withRouter(
      <PlaceOnMap
        page={page('region', undefined, [], {
          maps: [wood],
          pins: [{ map: wood, pinId: 'p2', label: 'Grimwood' }],
        })}
      />,
    )
    expect(await screen.findByRole('link', { name: 'Open Grimwood trails' })).toHaveAttribute(
      'href',
      '/maps/m2',
    )
  })

  it('renders nothing without a place or a map', async () => {
    withRouter(
      <>
        <p>Header</p>
        <PlaceOnMap page={page('region', undefined, [])} />
      </>,
    )
    expect(await screen.findByText('Header')).toBeInTheDocument()
    expect(screen.queryByRole('link')).not.toBeInTheDocument()
  })
})

describe('NotMarkedHint (ADR-138)', () => {
  it('leads to the editor of the first listed map', async () => {
    withRouter(<NotMarkedHint page={page('region', ['m2', 'm1'], [reach, wood], { maps: [reach] })} />)
    expect(await screen.findByText('Not marked on a map yet.')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Mark it on Grimwood trails' })).toHaveAttribute(
      'href',
      '/maps/m2/edit',
    )
  })

  it('names a listed map while the page is marked only on a map depicting it', async () => {
    withRouter(
      <NotMarkedHint
        page={page('region', ['m2'], [reach, wood], {
          maps: [reach],
          areas: [{ map: reach, areaId: 'a1', label: 'Keep' }],
        })}
      />,
    )
    expect(await screen.findByText('Not marked on a map yet.')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Mark it on Grimwood trails' })).toHaveAttribute(
      'href',
      '/maps/m2/edit',
    )
  })

  it('falls back to a map depicting the page', async () => {
    withRouter(<NotMarkedHint page={page('site', undefined, [], { maps: [reach] })} />)
    expect(await screen.findByRole('link', { name: 'Mark it on The Ember Reach' })).toHaveAttribute(
      'href',
      '/maps/m1/edit',
    )
  })

  it.each<[string, PageView]>([
    [
      'the page is marked',
      page('region', ['m1'], [reach], { pins: [{ map: reach, pinId: 'p1', label: 'Keep' }] }),
    ],
    [
      'the page is marked on a map it doesn’t list',
      page('region', ['m2'], [wood], { pins: [{ map: reach, pinId: 'p1', label: 'Keep' }] }),
    ],
    [
      'it is marked on the map it would name, which depicts it',
      page('region', ['m1'], [reach], {
        maps: [reach],
        areas: [{ map: reach, areaId: 'a1', label: 'Keep' }],
      }),
    ],
    [
      'it is marked on the map depicting it, and lists none',
      page('site', undefined, [], { maps: [reach], pins: [{ map: reach, pinId: 'p1', label: 'Keep' }] }),
    ],
    ['no map is listed or depicts the page', page('region', undefined, [])],
    ['the listed map is gone', page('region', ['m-gone'], [])],
    ['the kind has no maps field', page('character', undefined, [], { maps: [reach] })],
  ])('is absent when %s', async (_case, view) => {
    withRouter(
      <>
        <p>Tools</p>
        <NotMarkedHint page={view} />
      </>,
    )
    expect(await screen.findByText('Tools')).toBeInTheDocument()
    expect(screen.queryByText('Not marked on a map yet.')).not.toBeInTheDocument()
  })
})
