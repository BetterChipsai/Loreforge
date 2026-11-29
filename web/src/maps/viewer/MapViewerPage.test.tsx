import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import type { MapView } from '@/api/maps'
import { setViewAs } from '@/api/viewer'
import type { MapAreaProps } from '@/maps/MapArea'
import type { MapFocus } from '@/maps/mapCoords'
import type { PinMarkerProps } from '@/maps/PinMarker'

import { area, group, keep, keepAreas, pin } from './fixtures'
import { MapViewerPage } from './MapViewerPage'

/** The maps the server answers with; any other id is a 404, like a hidden map. */
const server = vi.hoisted(() => ({
  maps: new Map<string, unknown>(),
  /** The headers each read of a map was sent with. */
  reads: [] as { id: string; headers: Record<string, string> }[],
}))
vi.mock('@/api/maps', async (original) => {
  const actual = await original<typeof import('@/api/maps')>()
  const { ApiRequestError } = await import('@/api/client')
  return {
    ...actual,
    mapQuery: (viewer: { key: string; headers: Record<string, string> }, id: string) => ({
      queryKey: ['v', viewer.key, 'map', id],
      queryFn: () => {
        server.reads.push({ id, headers: viewer.headers })
        return server.maps.has(id)
          ? Promise.resolve(server.maps.get(id))
          : Promise.reject(new ApiRequestError(404, 'not_found', 'Not found'))
      },
    }),
  }
})

// Leaflet doesn't lay out in jsdom: the canvas shows what it was asked to draw, pins and areas
// are buttons (MapArea.test covers the real thing).
vi.mock('@/maps/MapCanvas', () => ({
  MapCanvas: ({
    floorId,
    overlayIds,
    focus,
    label,
    children,
  }: {
    floorId: string | null
    overlayIds: ReadonlySet<string>
    focus?: MapFocus | null
    label: string
    children?: ReactNode
  }) => (
    <div
      role="region"
      aria-label={label}
      data-floor={floorId ?? 'base'}
      data-overlays={[...overlayIds].sort().join(',')}
      data-focus={
        !focus
          ? ''
          : 'box' in focus
            ? `box:${focus.box.minX},${focus.box.minY},${focus.box.maxX},${focus.box.maxY}`
            : `${focus.x},${focus.y}`
      }
    >
      {children}
    </div>
  ),
}))
vi.mock('@/maps/PinMarker', () => ({
  PinMarker: ({ pin: shown, highlighted, sealed, onActivate, onHover }: PinMarkerProps) => (
    <button
      type="button"
      data-highlighted={highlighted ? 'true' : 'false'}
      data-sealed={sealed ? 'true' : 'false'}
      onClick={(event) => onActivate?.(shown, event.currentTarget, event.nativeEvent)}
      onMouseEnter={(event) => onHover?.(shown, event.currentTarget)}
      onMouseLeave={() => onHover?.(shown, null)}
    >
      {shown.label}
    </button>
  ),
}))
vi.mock('@/maps/MapArea', () => ({
  MapArea: ({
    area: shown,
    group: shownGroup,
    highlighted,
    sealed,
    interactive,
    stack,
    onActivate,
    onHover,
  }: MapAreaProps) => (
    <button
      type="button"
      data-kind="area"
      data-group={shownGroup?.id ?? ''}
      data-stack={stack ?? ''}
      data-interactive={String(interactive ?? true)}
      data-highlighted={highlighted ? 'true' : 'false'}
      data-sealed={sealed ? 'true' : 'false'}
      // Like a click on the fill: the popover points at the spot clicked (not an element), and
      // focus goes back to the chip.
      onClick={(event) =>
        onActivate?.(
          shown,
          {
            anchor: { getBoundingClientRect: () => new DOMRect(240, 260, 0, 0) },
            focus: event.currentTarget,
          },
          event.nativeEvent,
        )
      }
      onMouseEnter={(event) => onHover?.(shown, event.currentTarget)}
      onMouseLeave={() => onHover?.(shown, null)}
    >
      {shown.label}
    </button>
  ),
}))
const leaflet = vi.hoisted(() => ({ setView: vi.fn(), fitBounds: vi.fn(), getZoom: vi.fn(() => 1) }))
vi.mock('react-leaflet', () => ({ useMap: () => leaflet }))

const DM_ONLY = { kind: 'dm' } as const
const ALL_PLAYERS = { kind: 'allPlayers' } as const
const innPage = {
  id: 'p9',
  title: 'The Gilded Inn',
  slug: 'the-gilded-inn',
  kind: 'site' as const,
  summary: 'Warm beds, cold ale.',
}

function renderViewer({
  maps = [keep()],
  mapId = 'm1',
  pinId = null,
  areaId = null,
  from = null,
  role = 'player',
}: {
  maps?: MapView[]
  mapId?: string
  pinId?: string | null
  areaId?: string | null
  from?: string | null
  role?: 'dm' | 'player'
} = {}) {
  server.maps = new Map(maps.map((map) => [map.id, map]))
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: role === 'dm' ? 'dm' : 'a', username: role, displayName: role, role })
  client.setQueryData(['users'], [])
  const root = createRootRoute({
    component: () => <MapViewerPage mapId={mapId} pin={pinId} area={areaId} from={from} />,
  })
  const router = createRouter({
    routeTree: root,
    history: createMemoryHistory({ initialEntries: [`/maps/${mapId}`] }),
  })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return { router }
}

const pinButton = (name: string) => screen.getByRole('button', { name })
const shownPins = () =>
  within(screen.getByRole('region', { name: 'Map: Ravenhold keep' }))
    .queryAllByRole('button')
    .filter((button) => button.dataset.kind !== 'area')
    .map((button) => button.textContent)
const shownAreas = () =>
  within(screen.getByRole('region', { name: 'Map: Ravenhold keep' }))
    .queryAllByRole('button')
    .filter((button) => button.dataset.kind === 'area')
    .map((button) => button.textContent)

beforeEach(() => {
  leaflet.setView.mockReset()
  leaflet.fitBounds.mockReset()
  leaflet.getZoom.mockReturnValue(1)
})

describe('the legend', () => {
  it('opens on the default floor, overlays and groups, and marks layers without an image', async () => {
    renderViewer()
    await screen.findByRole('heading', { level: 1, name: 'Ravenhold keep' })

    const floors = screen.getByRole('group', { name: 'Floors' })
    expect(within(floors).getByRole('radio', { name: 'Grounds' })).not.toBeChecked()
    expect(within(floors).getByRole('radio', { name: 'Cellar' })).toBeChecked()
    expect(within(floors).getByRole('radio', { name: 'Attic (No image yet)' })).toBeDisabled()

    const overlays = screen.getByRole('group', { name: 'Overlays' })
    expect(within(overlays).getByRole('checkbox', { name: 'Borders' })).toBeChecked()
    expect(within(overlays).getByRole('checkbox', { name: 'Old roads' })).not.toBeChecked()
    const fog = within(overlays).getByRole('checkbox', { name: 'Fog (No image yet)' })
    expect(fog).toBeDisabled()
    expect(fog).not.toBeChecked()

    const groups = screen.getByRole('group', { name: 'Groups' })
    expect(within(groups).getByRole('checkbox', { name: 'Towns' })).toBeChecked()
    expect(within(groups).getByRole('checkbox', { name: 'Rumours' })).not.toBeChecked()

    const canvas = screen.getByRole('region', { name: 'Map: Ravenhold keep' })
    expect(canvas).toHaveAttribute('data-floor', 'cellar')
    expect(canvas).toHaveAttribute('data-overlays', 'borders')
    // The cellar's pins in groups that are on, and ungrouped ones.
    expect(shownPins()).toEqual(['Crypt', 'Wine cask'])
  })

  it('names the base image “Base map” when the DM gave it no name, and leaves out empty sections', async () => {
    renderViewer({
      maps: [keep({ baseLabel: null, layers: [keep().layers?.[0] ?? never()], groups: [] })],
    })
    const floors = await screen.findByRole('group', { name: 'Floors' })
    expect(within(floors).getByRole('radio', { name: 'Base map' })).toBeInTheDocument()
    expect(screen.queryByRole('group', { name: 'Overlays' })).not.toBeInTheDocument()
    expect(screen.queryByRole('group', { name: 'Groups' })).not.toBeInTheDocument()
  })

  it('switches floors, overlays and groups', async () => {
    const user = userEvent.setup()
    renderViewer()
    const canvas = await screen.findByRole('region', { name: 'Map: Ravenhold keep' })

    await user.click(screen.getByRole('radio', { name: 'Grounds' }))
    expect(canvas).toHaveAttribute('data-floor', 'base')
    expect(shownPins()).toEqual(['Gate', 'Well'])

    await user.click(screen.getByRole('checkbox', { name: 'Towns' }))
    expect(shownPins()).toEqual(['Well'])

    await user.click(screen.getByRole('checkbox', { name: 'Old roads' }))
    await user.click(screen.getByRole('checkbox', { name: 'Borders' }))
    expect(canvas).toHaveAttribute('data-overlays', 'roads')

    await user.click(screen.getByRole('checkbox', { name: 'Rumours' }))
    await user.click(screen.getByRole('radio', { name: 'Cellar' }))
    expect(shownPins()).toEqual(['Whispering wall', 'Wine cask'])
  })

  it('draws the areas of the shown floor whose group is on, largest first, and hides a group’s areas with it', async () => {
    const user = userEvent.setup()
    // Sent smallest first.
    renderViewer({ maps: [keep({ areas: keepAreas().reverse() })] })
    await screen.findByRole('region', { name: 'Map: Ravenhold keep' })
    // The cellar is on by default; its area is in Rumours, which is off.
    expect(shownAreas()).toEqual([])

    await user.click(screen.getByRole('radio', { name: 'Grounds' }))
    expect(shownAreas()).toEqual(['Old walls', 'Market square'])
    // Each with its group (for its colour), its fill taking clicks, all in one stack.
    expect(pinButton('Old walls')).toHaveAttribute('data-group', '')
    expect(pinButton('Market square')).toHaveAttribute('data-group', 'towns')
    for (const name of ['Old walls', 'Market square']) {
      expect(pinButton(name)).toHaveAttribute('data-interactive', 'true')
      expect(pinButton(name)).toHaveAttribute('data-stack', 'walls:polygon market:rectangle')
    }
    await user.click(screen.getByRole('checkbox', { name: 'Towns' }))
    expect(shownAreas()).toEqual(['Old walls'])
    expect(pinButton('Old walls')).toHaveAttribute('data-stack', 'walls:polygon')
    expect(shownPins()).toEqual(['Well'])

    await user.click(screen.getByRole('checkbox', { name: 'Rumours' }))
    await user.click(screen.getByRole('radio', { name: 'Cellar' }))
    expect(shownAreas()).toEqual(['Haunted cellar'])
  })

  it('shows the map’s description and scale', async () => {
    renderViewer({
      maps: [
        keep({
          description: {
            type: 'doc',
            content: [
              { type: 'paragraph', content: [{ type: 'text', text: 'Drawn by a nervous cartographer.' }] },
            ],
          },
          scale: { distance: 0.25, unit: 'miles' },
        }),
      ],
    })
    expect(await screen.findByText('Drawn by a nervous cartographer.')).toBeInTheDocument()
    expect(screen.getByText('1 pixel = 0.25 miles')).toBeInTheDocument()
  })

  it('becomes a bottom sheet on phones that opens, closes with Escape and returns focus', async () => {
    const user = userEvent.setup()
    renderViewer()
    const toggle = await screen.findByRole('button', { name: 'Show legend' })
    expect(toggle).toHaveAttribute('aria-expanded', 'false')

    await user.click(toggle)
    expect(toggle).toHaveAttribute('aria-expanded', 'true')
    await waitFor(() => expect(screen.getByRole('button', { name: 'Close legend' })).toHaveFocus())

    await user.keyboard('{Escape}')
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    expect(toggle).toHaveFocus()
  })
})

describe('activating a pin', () => {
  // jsdom lays nothing out: give the viewport a size and put every element on screen, so popovers
  // don't count their pin as scrolled out of view (they hide then).
  beforeEach(() => {
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
      DOMRect.fromRect({ x: 200, y: 200, width: 32, height: 32 }),
    )
    vi.spyOn(document.documentElement, 'clientWidth', 'get').mockReturnValue(1024)
    vi.spyOn(document.documentElement, 'clientHeight', 'get').mockReturnValue(768)
  })
  afterEach(() => {
    vi.restoreAllMocks()
  })

  const linked = () =>
    keep({
      pins: [
        pin({ id: 'inn', label: 'Inn', floorId: 'cellar', linkPage: innPage }),
        pin({
          id: 'stairs',
          label: 'Stairs',
          floorId: 'cellar',
          linkMap: { id: 'm2', title: 'Deep vaults' },
        }),
        pin({
          id: 'cask',
          label: 'Wine cask',
          floorId: 'cellar',
          description: {
            type: 'doc',
            content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Smells of vinegar.' }] }],
          },
        }),
      ],
    })

  it('opens the linked page', async () => {
    const user = userEvent.setup()
    const { router } = renderViewer({ maps: [linked()] })
    await user.click(await screen.findByRole('button', { name: 'Inn' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/p/p9/the-gilded-inn'))
  })

  it('drills down into the linked map with the way back', async () => {
    const user = userEvent.setup()
    const { router } = renderViewer({ maps: [linked()] })
    await user.click(await screen.findByRole('button', { name: 'Stairs' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps/m2'))
    expect(router.state.location.search).toEqual({ from: 'm1' })
  })

  it('shows its own label and description otherwise; Escape closes it and returns to the pin', async () => {
    const user = userEvent.setup()
    const { router } = renderViewer({ maps: [linked()] })
    const cask = await screen.findByRole('button', { name: 'Wine cask' })
    await user.click(cask)

    const popover = await screen.findByRole('dialog', { name: 'Wine cask' })
    expect(within(popover).getByText('Smells of vinegar.')).toBeInTheDocument()
    expect(router.state.location.pathname).toBe('/maps/m1')

    await user.keyboard('{Escape}')
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    await waitFor(() => expect(cask).toHaveFocus())
  })

  it('closes the popover with its close button too', async () => {
    const user = userEvent.setup()
    renderViewer({ maps: [linked()] })
    const cask = await screen.findByRole('button', { name: 'Wine cask' })
    await user.click(cask)
    const popover = await screen.findByRole('dialog', { name: 'Wine cask' })
    await user.click(within(popover).getByRole('button', { name: 'Close' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    await waitFor(() => expect(cask).toHaveFocus())
  })

  describe('on a pointer that can hover', () => {
    // Restored by the `restoreAllMocks` above.
    beforeEach(() => {
      const plain = window.matchMedia.bind(window)
      vi.spyOn(window, 'matchMedia').mockImplementation((query: string) => ({
        ...plain(query),
        matches: query === '(hover: hover)',
      }))
    })

    it('previews the linked page’s title and summary', async () => {
      const user = userEvent.setup()
      renderViewer({ maps: [linked()] })
      await user.hover(await screen.findByRole('button', { name: 'Inn' }))
      expect(await screen.findByText('Warm beds, cold ale.')).toBeInTheDocument()
      expect(screen.getByText('The Gilded Inn')).toBeInTheDocument()

      await user.unhover(screen.getByRole('button', { name: 'Inn' }))
      await waitFor(() => expect(screen.queryByText('Warm beds, cold ale.')).not.toBeInTheDocument())

      // A pin without a visible linked page has nothing to preview.
      await user.hover(screen.getByRole('button', { name: 'Stairs' }))
      expect(screen.queryByText('Deep vaults')).not.toBeInTheDocument()
    })
  })

  it('shows no preview where nothing can hover (touch screens)', async () => {
    const user = userEvent.setup()
    renderViewer({ maps: [linked()] })
    await user.hover(await screen.findByRole('button', { name: 'Inn' }))
    expect(screen.queryByText('Warm beds, cold ale.')).not.toBeInTheDocument()
  })
})

describe('activating an area (ADR-135)', () => {
  beforeEach(() => {
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
      DOMRect.fromRect({ x: 200, y: 200, width: 32, height: 32 }),
    )
    vi.spyOn(document.documentElement, 'clientWidth', 'get').mockReturnValue(1024)
    vi.spyOn(document.documentElement, 'clientHeight', 'get').mockReturnValue(768)
  })
  afterEach(() => {
    vi.restoreAllMocks()
  })

  const marsh = {
    type: 'doc',
    content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Reeds and old bones.' }] }],
  }
  const linked = () =>
    keep({
      layers: [],
      groups: [],
      areas: [
        area({ id: 'inn-yard', label: 'Inn yard', linkPage: innPage }),
        area({ id: 'vaults', label: 'Vault district', linkMap: { id: 'm2', title: 'Deep vaults' } }),
        area({ id: 'marsh', label: 'Salt marshes', description: marsh }),
      ],
    })

  it('opens the linked page', async () => {
    const user = userEvent.setup()
    const { router } = renderViewer({ maps: [linked()] })
    await user.click(await screen.findByRole('button', { name: 'Inn yard' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/p/p9/the-gilded-inn'))
  })

  it('drills down into the linked map with the way back', async () => {
    const user = userEvent.setup()
    const { router } = renderViewer({ maps: [linked()] })
    await user.click(await screen.findByRole('button', { name: 'Vault district' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps/m2'))
    expect(router.state.location.search).toEqual({ from: 'm1' })
  })

  it('shows its own label and description at the spot clicked otherwise; Escape returns to its label', async () => {
    const user = userEvent.setup()
    const { router } = renderViewer({ maps: [linked()] })
    const chip = await screen.findByRole('button', { name: 'Salt marshes' })
    await user.click(chip)

    const popover = await screen.findByRole('dialog', { name: 'Salt marshes' })
    expect(within(popover).getByText('Reeds and old bones.')).toBeInTheDocument()
    expect(router.state.location.pathname).toBe('/maps/m1')

    await user.keyboard('{Escape}')
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    await waitFor(() => expect(chip).toHaveFocus())
  })

  it('previews a linked page on hover, where the pointer can hover', async () => {
    const plain = window.matchMedia.bind(window)
    vi.spyOn(window, 'matchMedia').mockImplementation((query: string) => ({
      ...plain(query),
      matches: query === '(hover: hover)',
    }))
    const user = userEvent.setup()
    renderViewer({ maps: [linked()] })
    await user.hover(await screen.findByRole('button', { name: 'Inn yard' }))
    expect(await screen.findByText('Warm beds, cold ale.')).toBeInTheDocument()
    await user.unhover(screen.getByRole('button', { name: 'Inn yard' }))
    await waitFor(() => expect(screen.queryByText('Warm beds, cold ale.')).not.toBeInTheDocument())
    // An area without a visible linked page has nothing to preview.
    await user.hover(screen.getByRole('button', { name: 'Salt marshes' }))
    expect(document.querySelector('[data-radix-popper-content-wrapper]')).toBeNull()
  })
})

describe('deep links', () => {
  it('open centred on the pin, with its floor and group shown and the pin highlighted', async () => {
    renderViewer({ pinId: 'whisper' })
    const canvas = await screen.findByRole('region', { name: 'Map: Ravenhold keep' })
    expect(canvas).toHaveAttribute('data-focus', '640,480')
    expect(screen.getByRole('radio', { name: 'Cellar' })).toBeChecked()
    expect(screen.getByRole('checkbox', { name: 'Rumours' })).toBeChecked()
    expect(pinButton('Whispering wall')).toHaveAttribute('data-highlighted', 'true')
    expect(pinButton('Crypt')).toHaveAttribute('data-highlighted', 'false')
  })

  it('switch to the base image for a pin there', async () => {
    renderViewer({ pinId: 'gate' })
    const canvas = await screen.findByRole('region', { name: 'Map: Ravenhold keep' })
    expect(canvas).toHaveAttribute('data-floor', 'base')
    expect(pinButton('Gate')).toHaveAttribute('data-highlighted', 'true')
  })

  it('ignore unknown or hidden pins silently', async () => {
    renderViewer({ pinId: 'not-yours' })
    const canvas = await screen.findByRole('region', { name: 'Map: Ravenhold keep' })
    expect(canvas).toHaveAttribute('data-focus', '')
    expect(canvas).toHaveAttribute('data-floor', 'cellar')
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
  })

  it('fit the map to a linked area, with its floor and group shown and the area highlighted', async () => {
    renderViewer({ maps: [keep({ areas: keepAreas() })], areaId: 'haunt' })
    const canvas = await screen.findByRole('region', { name: 'Map: Ravenhold keep' })
    expect(canvas).toHaveAttribute('data-focus', 'box:1100,400,1300,600')
    expect(canvas).toHaveAttribute('data-floor', 'cellar')
    expect(screen.getByRole('checkbox', { name: 'Rumours' })).toBeChecked()
    expect(pinButton('Haunted cellar')).toHaveAttribute('data-highlighted', 'true')
    expect(pinButton('Whispering wall')).toHaveAttribute('data-highlighted', 'false')
  })

  it('ignore unknown or hidden areas silently', async () => {
    renderViewer({ maps: [keep({ areas: keepAreas() })], areaId: 'not-yours' })
    const canvas = await screen.findByRole('region', { name: 'Map: Ravenhold keep' })
    expect(canvas).toHaveAttribute('data-focus', '')
    expect(canvas).toHaveAttribute('data-floor', 'cellar')
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    for (const button of within(canvas).getAllByRole('button')) {
      expect(button).toHaveAttribute('data-highlighted', 'false')
    }
  })

  it('let a visible pin win over an area', async () => {
    renderViewer({ maps: [keep({ areas: keepAreas() })], pinId: 'gate', areaId: 'haunt' })
    const canvas = await screen.findByRole('region', { name: 'Map: Ravenhold keep' })
    expect(canvas).toHaveAttribute('data-focus', '100,200')
    expect(canvas).toHaveAttribute('data-floor', 'base')
    expect(pinButton('Gate')).toHaveAttribute('data-highlighted', 'true')
    expect(shownAreas()).toEqual(['Old walls', 'Market square'])
    expect(pinButton('Market square')).toHaveAttribute('data-highlighted', 'false')
  })
})

describe('finding a pin', () => {
  it('filters by label regardless of case and accents, announces the count and shows the choice', async () => {
    const user = userEvent.setup()
    renderViewer({
      maps: [
        keep({
          pins: [...(keep().pins ?? []), pin({ id: 'elan', label: 'Élan shrine', groupId: 'rumours' })],
        }),
      ],
    })
    const search = await screen.findByRole('combobox', { name: 'Find a pin' })

    await user.type(search, 'WHISP')
    expect(screen.getByRole('status')).toHaveTextContent('1 pin found')
    expect(search).toHaveAttribute('aria-expanded', 'true')
    expect(screen.getByRole('option', { name: 'Whispering wall Cellar' })).toHaveAttribute(
      'aria-selected',
      'true',
    )

    await user.keyboard('{Enter}')
    expect(search).toHaveAttribute('aria-expanded', 'false')
    expect(screen.getByRole('checkbox', { name: 'Rumours' })).toBeChecked()
    expect(pinButton('Whispering wall')).toHaveAttribute('data-highlighted', 'true')
    // Centred at native size (2^3 map pixels per base pixel's unit), never zooming out.
    expect(leaflet.setView).toHaveBeenCalledWith([-480 / 8, 640 / 8], 3, { animate: true })

    await user.clear(search)
    await user.type(search, 'elan')
    await user.click(screen.getByRole('option', { name: 'Élan shrine' }))
    expect(screen.getByRole('radio', { name: 'Grounds' })).toBeChecked()
    expect(pinButton('Élan shrine')).toHaveAttribute('data-highlighted', 'true')
    expect(leaflet.setView).toHaveBeenCalledTimes(2)
  })

  it('finds areas too when the map has them, and fits the map to the one chosen', async () => {
    const user = userEvent.setup()
    renderViewer({ maps: [keep({ areas: keepAreas() })] })
    const search = await screen.findByRole('combobox', { name: 'Find a pin or area' })

    await user.type(search, 'market')
    expect(screen.getByRole('status')).toHaveTextContent('1 match')
    await user.click(screen.getByRole('option', { name: 'Area Market square' }))
    expect(screen.getByRole('radio', { name: 'Grounds' })).toBeChecked()
    expect(pinButton('Market square')).toHaveAttribute('data-highlighted', 'true')
    // The box (600, 400)–(900, 600) at 2^3 map pixels per unit; never zoomed in past native size.
    expect(leaflet.fitBounds).toHaveBeenCalledWith(
      [
        [-75, 75],
        [-50, 112.5],
      ],
      { padding: [48, 48], maxZoom: 3, animate: true },
    )

    await user.clear(search)
    await user.type(search, 'wall')
    expect(screen.getByRole('status')).toHaveTextContent('2 matches')
    expect(screen.getByRole('option', { name: 'Pin Whispering wall Cellar' })).toBeInTheDocument()
    expect(screen.getByRole('option', { name: 'Area Old walls' })).toBeInTheDocument()
    // Labels by name, so the area comes first; the pin is one down.
    await user.keyboard('{ArrowDown}{Enter}')
    expect(screen.getByRole('radio', { name: 'Cellar' })).toBeChecked()
    expect(pinButton('Whispering wall')).toHaveAttribute('data-highlighted', 'true')
    expect(leaflet.setView).toHaveBeenCalledWith([-480 / 8, 640 / 8], 3, { animate: true })
  })

  it('fits a chosen area without zooming out when the reader is closer than native size', async () => {
    leaflet.getZoom.mockReturnValue(5)
    const user = userEvent.setup()
    renderViewer({ maps: [keep({ areas: keepAreas() })] })
    await user.type(await screen.findByRole('combobox', { name: 'Find a pin or area' }), 'market')
    await user.click(screen.getByRole('option', { name: 'Area Market square' }))
    expect(leaflet.fitBounds).toHaveBeenCalledWith(expect.anything(), {
      padding: [48, 48],
      maxZoom: 5,
      animate: true,
    })
  })

  it('is there on a map with areas and no pins', async () => {
    renderViewer({ maps: [keep({ pins: [], areas: keepAreas() })] })
    expect(await screen.findByRole('combobox', { name: 'Find a pin or area' })).toBeInTheDocument()
  })

  it('says when nothing matches', async () => {
    const user = userEvent.setup()
    renderViewer()
    await user.type(await screen.findByRole('combobox', { name: 'Find a pin' }), 'dragon')
    expect(screen.getByRole('status')).toHaveTextContent('0 pins found')
    expect(screen.getByText('No pin matches “dragon”. Try a shorter or different name.')).toBeInTheDocument()
  })
})

describe('the way back', () => {
  it('leads to the map a drill-down came from', async () => {
    renderViewer({ maps: [keep(), keep({ id: 'm0', title: 'The Vale' })], from: 'm0' })
    const back = await screen.findByRole('link', { name: 'Back to The Vale' })
    expect(back).toHaveAttribute('href', '/maps/m0')
  })

  it('leads to the depicted page when that map is hidden or gone', async () => {
    renderViewer({ from: 'hidden-map' })
    const back = await screen.findByRole('link', { name: 'Back to Ravenhold' })
    expect(back).toHaveAttribute('href', '/p/site-1/ravenhold')
    expect(screen.queryByRole('link', { name: /hidden/ })).not.toBeInTheDocument()
  })

  it('leads to all maps when the map depicts nothing the viewer can see', async () => {
    renderViewer({ maps: [keep({ depicts: null })] })
    expect(await screen.findByRole('link', { name: 'All maps' })).toHaveAttribute('href', '/maps')
  })
})

describe('who sees what', () => {
  it('shows a hidden or missing map as not found', async () => {
    renderViewer({ mapId: 'nope' })
    expect(await screen.findByRole('heading', { name: 'Page not found' })).toBeInTheDocument()
  })

  it('gives players no editor link', async () => {
    renderViewer()
    await screen.findByRole('heading', { level: 1, name: 'Ravenhold keep' })
    expect(screen.queryByRole('link', { name: 'Edit map' })).not.toBeInTheDocument()
  })

  it('gives DMs the editor and seals what not every player can see', async () => {
    const slot = (audience: typeof DM_ONLY | typeof ALL_PLAYERS) => ({
      audience,
      effectiveAudience: audience,
    })
    const pinDm = (audience: typeof DM_ONLY | typeof ALL_PLAYERS) => ({ ...slot(audience), mentions: [] })
    const map = keep({
      groups: [group({ id: 'towns', name: 'Towns', dm: slot(DM_ONLY) })],
      pins: [
        pin({ id: 'crypt', label: 'Crypt', floorId: 'cellar', dm: pinDm(DM_ONLY) }),
        pin({ id: 'cask', label: 'Wine cask', floorId: 'cellar', dm: pinDm(ALL_PLAYERS) }),
      ],
      areas: [
        area({ id: 'dark', label: 'Dark corner', floorId: 'cellar', dm: pinDm(DM_ONLY) }),
        area({ id: 'stairs', label: 'Cellar stairs', floorId: 'cellar', dm: pinDm(ALL_PLAYERS) }),
      ],
      dm: {
        audience: ALL_PLAYERS,
        effectiveAudience: ALL_PLAYERS,
        universeAudience: ALL_PLAYERS,
        createdAt: '2026-10-01T00:00:00Z',
        updatedAt: '2026-10-01T00:00:00Z',
        secretBlocks: [],
        mentions: [],
        stillHidden: [],
      },
    })
    renderViewer({ maps: [map], role: 'dm' })
    const edit = await screen.findByRole('link', { name: 'Edit map' })
    expect(edit).toHaveAttribute('href', '/maps/m1/edit')
    expect(pinButton('Crypt')).toHaveAttribute('data-sealed', 'true')
    expect(pinButton('Wine cask')).toHaveAttribute('data-sealed', 'false')
    expect(pinButton('Dark corner')).toHaveAttribute('data-sealed', 'true')
    expect(pinButton('Cellar stairs')).toHaveAttribute('data-sealed', 'false')
    expect(screen.getByRole('checkbox', { name: 'Towns Not every player can see this' })).toBeChecked()
  })

  it('says when the map has no image yet, and points DMs to the editor', async () => {
    renderViewer({ maps: [keep({ image: null })], role: 'dm' })
    expect(await screen.findByText('This map has no image yet.')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Upload an image in the map editor' })).toHaveAttribute(
      'href',
      '/maps/m1/edit',
    )
    expect(screen.queryByRole('combobox', { name: 'Find a pin' })).not.toBeInTheDocument()
  })

  it('tells players the same without the editor link', async () => {
    renderViewer({ maps: [keep({ image: null })] })
    expect(await screen.findByText('This map has no image yet.')).toBeInTheDocument()
    expect(screen.queryByRole('link', { name: 'Upload an image in the map editor' })).not.toBeInTheDocument()
  })
})

describe('viewing as a player', () => {
  afterEach(() => setViewAs(null))

  it('shows a DM the player’s map, with a way back to editing it', async () => {
    const user = userEvent.setup()
    setViewAs('mira')
    server.reads = []
    const { router } = renderViewer({ role: 'dm' })
    await screen.findByRole('heading', { level: 1, name: 'Ravenhold keep' })
    // Read as Mira, so the server projects it for her.
    expect(server.reads).toEqual([{ id: 'm1', headers: { 'X-View-As': 'mira' } }])
    expect(screen.queryByRole('link', { name: 'Edit map' })).not.toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Edit as DM' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps/m1/edit'))
    expect(window.sessionStorage.getItem('loreforge.viewAs')).toBeNull()
  })

  it('seals nothing while a DM views as a player', async () => {
    setViewAs('mira')
    const sealedArea = area({
      id: 'dark',
      label: 'Dark corner',
      floorId: 'cellar',
      dm: { audience: DM_ONLY, effectiveAudience: DM_ONLY, mentions: [] },
    })
    renderViewer({ maps: [keep({ areas: [sealedArea] })], role: 'dm' })
    expect(await screen.findByRole('button', { name: 'Dark corner' })).toHaveAttribute('data-sealed', 'false')
  })

  it('offers players no way into the editor', async () => {
    setViewAs('mira')
    renderViewer({ role: 'player' })
    await screen.findByRole('heading', { level: 1, name: 'Ravenhold keep' })
    expect(screen.queryByRole('button', { name: 'Edit as DM' })).not.toBeInTheDocument()
  })
})

function never(): never {
  throw new Error('fixture layer missing')
}
