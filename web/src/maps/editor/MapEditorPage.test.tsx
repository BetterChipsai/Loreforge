import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import {
  createBrowserHistory,
  createMemoryHistory,
  createRootRoute,
  createRouter,
  type RouterHistory,
  RouterProvider,
} from '@tanstack/react-router'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { JSONContent } from '@tiptap/core'
import type { Map as LeafletMap } from 'leaflet'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError } from '@/api/client'
import { type AreaShape, type AreaView, mapKeys, type MapView, type PinView } from '@/api/maps'
import type { User } from '@/api/users'
import { setViewAs } from '@/api/viewer'

import type { Draft, DrawEvent, Tool } from './drawing'
import { MapEditorPage } from './MapEditorPage'
import { dmScope, players, testArea, testFloor, testMap, testPin } from './testing'

const api = vi.hoisted(() => ({
  fetchMap: vi.fn(),
  createPin: vi.fn(),
  updatePin: vi.fn(),
  createArea: vi.fn(),
  updateArea: vi.fn(),
  updatePins: vi.fn(),
  updateAreas: vi.fn(),
}))
vi.mock('@/api/maps', async (original) => {
  const actual = await original<typeof import('@/api/maps')>()
  return {
    ...actual,
    mapQuery: (viewer: Parameters<typeof actual.mapQuery>[0], id: string) => ({
      queryKey: actual.mapKeys.map(viewer, id),
      queryFn: () => api.fetchMap(id) as Promise<MapView>,
    }),
    createPin: api.createPin,
    updatePin: api.updatePin,
    createArea: api.createArea,
    updateArea: api.updateArea,
    updatePins: api.updatePins,
    updateAreas: api.updateAreas,
  }
})
const people = vi.hoisted(() => ({ players: [] as User[] }))
vi.mock('@/api/users', () => ({
  usePlayers: () => ({
    players: people.players,
    names: new Map(people.players.map((player) => [player.id, player.displayName])),
  }),
}))
// TipTap needs a real layout engine; the stand-in hands the test the editor's change callback.
const description = vi.hoisted(() => {
  const standIn: { onChange: (doc: JSONContent) => void } = { onChange: () => undefined }
  return standIn
})
vi.mock('@/editor/RichTextEditor', async () => {
  const { useLayoutEffect } = await import('react')
  return {
    RichTextEditor: ({ onChange }: { onChange: (doc: JSONContent) => void }) => {
      useLayoutEffect(() => {
        description.onChange = onChange
      })
      return null
    },
  }
})

// Leaflet doesn't lay out in jsdom. The stand-in canvas offers what the real one does: a click on
// the map (or, with a shape tool, a point set at one of four places, also by a double click, and
// Enter), per pin a click, a Shift-click, Enter and a drag, and per area a click on its label, a
// Shift-click and a drag of a handle (to a fixed shape). Its Leaflet map only says where its centre
// is ((1000, 500) at the native zoom unless moved) and records what it was fitted to.
const corners = vi.hoisted(() => ({
  A: { x: 100.4, y: 100.6 },
  B: { x: 300, y: 100 },
  C: { x: 200, y: 300.2 },
  D: { x: 500, y: 99 },
}))
const view = vi.hoisted(() => ({
  centre: { lat: -62.5, lng: 125 },
  fitted: [] as unknown[],
  fitOptions: [] as unknown[],
}))
/** Where the stand-in's handle drag takes an area (reset before each test). */
const RESHAPED: AreaShape = { kind: 'rectangle', x: 120, y: 130, width: 300, height: 140 }
const reshaped = vi.hoisted(() => {
  const target: { shape: AreaShape } = {
    shape: { kind: 'rectangle', x: 120, y: 130, width: 300, height: 140 },
  }
  return target
})
vi.mock('./EditorCanvas', async () => {
  const { useEffect } = await import('react')
  const { areasOn, pinsOn } = await import('./editorModel')
  const leaflet = {
    getCenter: () => view.centre,
    getZoom: () => 3,
    panTo: () => undefined,
    fitBounds: (bounds: unknown, options: unknown) => {
      view.fitted.push(bounds)
      view.fitOptions.push(options)
    },
  } as unknown as LeafletMap
  return {
    EditorCanvas: ({
      map,
      floorId,
      selection,
      tool,
      draft,
      onMapClick,
      onDraw,
      onActivate,
      onActivateArea,
      onMove,
      onReshape,
      onLeaflet,
      drawingHelp,
    }: {
      map: MapView
      floorId: string | null
      selection: { ids: ReadonlySet<string> }
      tool: Tool
      draft: Draft | null
      onMapClick: (x: number, y: number) => void
      onDraw: (event: DrawEvent) => void
      onActivate: (pin: PinView, additive: boolean, keyboard: boolean) => void
      onActivateArea: (area: AreaView, additive: boolean, keyboard: boolean) => void
      onMove: (pin: PinView, x: number, y: number) => void
      onReshape: (area: AreaView, shape: AreaShape) => Promise<unknown>
      onLeaflet: (map: LeafletMap | null) => void
      drawingHelp?: string
    }) => {
      useEffect(() => {
        onLeaflet(leaflet)
        return () => onLeaflet(null)
      }, [onLeaflet])
      return (
        <div
          data-testid="canvas"
          data-tool={tool}
          data-points={draft ? draft.points.length : 'none'}
          data-help={drawingHelp}
        >
          {tool === 'pin' ? (
            <button type="button" onClick={() => onMapClick(10.4, 20.6)}>
              Click the map
            </button>
          ) : (
            <>
              {Object.entries(corners).map(([name, point]) => (
                <span key={name}>
                  <button type="button" onClick={() => onDraw({ type: 'click', point, detail: 1 })}>
                    Click the map at {name}
                  </button>
                  <button type="button" onClick={() => onDraw({ type: 'click', point, detail: 2 })}>
                    Double-click the map at {name}
                  </button>
                </span>
              ))}
              <button type="button" onClick={() => onDraw({ type: 'finish' })}>
                Press Enter on the map
              </button>
            </>
          )}
          {areasOn(map, floorId).map((area) => (
            <span
              key={area.id}
              data-testid={`area-${area.id}`}
              data-selected={selection.ids.has(`area:${area.id}`)}
              data-shape={JSON.stringify(area.shape)}
            >
              <button type="button" onClick={() => onActivateArea(area, false, false)}>
                Click the label of {area.label}
              </button>
              <button type="button" onClick={() => onActivateArea(area, true, false)}>
                Shift-click the label of {area.label}
              </button>
              <button type="button" onClick={() => void onReshape(area, reshaped.shape)}>
                Drag a handle of {area.label}
              </button>
              <button type="button" onClick={() => onActivateArea(area, false, true)}>
                Press Enter on the label of {area.label}
              </button>
            </span>
          ))}
          {pinsOn(map, floorId).map((pin) => (
            <span
              key={pin.id}
              data-testid={`pin-${pin.id}`}
              data-x={pin.x}
              data-selected={selection.ids.has(`pin:${pin.id}`)}
            >
              <button type="button" onClick={() => onActivate(pin, false, false)}>
                Click {pin.label}
              </button>
              <button type="button" onClick={() => onActivate(pin, true, false)}>
                Shift-click {pin.label}
              </button>
              <button type="button" onClick={() => onActivate(pin, false, true)}>
                Press Enter on {pin.label}
              </button>
              <button type="button" onClick={() => onMove(pin, 5, 6)}>
                Drag {pin.label}
              </button>
            </span>
          ))}
        </div>
      )
    },
  }
})
// The panels are another part's work; here they only need to be there.
vi.mock('./panels/MapSettingsPanel', () => ({ MapSettingsPanel: () => <p>Map settings panel</p> }))
vi.mock('./panels/LayersPanel', async () => {
  const { useState } = await import('react')
  return {
    // With state of its own, like an upload under way (and its error), that a tab switch must keep.
    LayersPanel: () => {
      const [uploads, setUploads] = useState(0)
      return (
        <>
          <p>Layers panel</p>
          <button type="button" onClick={() => setUploads((count) => count + 1)}>
            Upload a layer image
          </button>
          <p>Uploads under way: {uploads}</p>
        </>
      )
    },
  }
})
vi.mock('./panels/GroupsPanel', () => ({ GroupsPanel: () => <p>Groups panel</p> }))
vi.mock('./panels/StillHiddenPanel', () => ({
  StillHiddenPanel: ({
    onSelectPin,
    onSelectArea,
  }: {
    onSelectPin: (id: string) => void
    onSelectArea: (id: string) => void
  }) => (
    <>
      <button type="button" onClick={() => onSelectPin('shaft')}>
        Open the hidden shaft
      </button>
      <button type="button" onClick={() => onSelectArea('seam')}>
        Open the hidden seam
      </button>
    </>
  ),
}))

const map = testMap({
  layers: [testFloor('mines', { name: 'Mines' })],
  pins: [
    testPin('a', { label: 'Emberfall' }),
    testPin('b', { label: 'Old tower' }),
    testPin('shaft', { label: 'Shaft', floorId: 'mines' }),
  ],
  areas: [
    testArea('vale', { label: 'The Vale' }),
    testArea('seam', {
      label: 'Silver seam',
      floorId: 'mines',
      shape: { kind: 'circle', x: 1500, y: 600, radius: 50 },
    }),
  ],
})

/** The map once the server has added `area`. */
function withArea(area: AreaView): MapView {
  return testMap({ ...map, areas: [...(map.areas ?? []), area] })
}

function renderPage(history: RouterHistory = createMemoryHistory()) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  const root = createRootRoute({ component: () => <MapEditorPage mapId="map" /> })
  const router = createRouter({ routeTree: root, history })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return { client, router }
}

/**
 * Chooses a player in "Preview as player". The menu is opened from the keyboard: in jsdom a click
 * can hand focus back to the trigger after Radix opened the menu, which closes it again.
 */
async function previewAs(user: ReturnType<typeof userEvent.setup>, name: string) {
  const trigger = await screen.findByRole('button', { name: 'Preview as player' })
  act(() => trigger.focus())
  await user.keyboard('{Enter}')
  await user.click(await screen.findByRole('menuitem', { name }))
}

const ruins: JSONContent = {
  type: 'doc',
  content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Crumbling walls.' }] }],
}

describe('MapEditorPage', () => {
  beforeEach(() => {
    api.fetchMap.mockReset()
    api.fetchMap.mockResolvedValue(map)
    api.createPin.mockReset()
    api.updatePin.mockReset()
    api.updatePin.mockResolvedValue(map)
    api.createArea.mockReset()
    api.updateArea.mockReset()
    api.updateArea.mockResolvedValue(map)
    api.updatePins.mockReset()
    api.updatePins.mockResolvedValue(map)
    api.updateAreas.mockReset()
    api.updateAreas.mockResolvedValue(map)
    view.centre = { lat: -62.5, lng: 125 }
    view.fitted = []
    view.fitOptions = []
    reshaped.shape = RESHAPED
    people.players = []
  })
  afterEach(() => setViewAs(null))

  it('shows the map’s title, a way to view it and the canvas', async () => {
    renderPage()
    expect(await screen.findByRole('heading', { level: 1, name: 'The Vale' })).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'View map' })).toHaveAttribute('href', '/maps/map')
    expect(screen.getByTestId('canvas')).toBeInTheDocument()
    expect(screen.getByRole('tab', { name: 'Pins and areas' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByRole('heading', { name: 'Pins and areas on Base map' })).toBeInTheDocument()
    // Both pins on the base image are DM-only: the list marks them.
    expect(screen.getAllByText('Not every player can see this pin')).toHaveLength(2)
  })

  it('answers a missing map like any missing page', async () => {
    api.fetchMap.mockRejectedValue(new ApiRequestError(404, 'not_found', 'gone'))
    renderPage()
    expect(await screen.findByRole('heading', { name: 'Page not found' })).toBeInTheDocument()
  })

  it('is closed while viewing as a player', async () => {
    setViewAs('mira')
    renderPage()
    expect(
      await screen.findByText(/You’re viewing the wiki as a player, which is read-only/),
    ).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'View map' })).toBeInTheDocument()
    expect(api.fetchMap).not.toHaveBeenCalled()
  })

  it('invites the first upload before the map has an image', async () => {
    api.fetchMap.mockResolvedValue(testMap({ image: null }))
    renderPage()
    expect(await screen.findByRole('heading', { name: 'This map has no image yet' })).toBeInTheDocument()
    expect(screen.queryByTestId('canvas')).not.toBeInTheDocument()
    expect(
      screen.getByText('Upload the map image first. Then place pins and draw areas on it.'),
    ).toBeInTheDocument()
  })

  it('adds a pin where the map is clicked, opens it and focuses its label', async () => {
    const user = userEvent.setup()
    const added = testMap({ ...map, pins: [...(map.pins ?? []), testPin('new', { label: 'New pin' })] })
    api.createPin.mockResolvedValue({ id: 'new', map: added })
    renderPage()
    await user.click(await screen.findByRole('button', { name: 'Click the map' }))
    // DM-only by default: no audience is sent (INV-6).
    expect(api.createPin).toHaveBeenCalledWith('map', { x: 10, y: 21, label: 'New pin' })
    const label = await screen.findByRole('textbox', { name: 'Label' })
    expect(label).toHaveValue('New pin')
    await waitFor(() => expect(label).toHaveFocus())
    expect(screen.getByText('Added a pin. Name it in the side panel.')).toBeInTheDocument()
  })

  it('adds pins to the floor being edited', async () => {
    const user = userEvent.setup()
    api.createPin.mockResolvedValue({ id: 'new', map })
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Mines' }))
    expect(screen.getByRole('heading', { name: 'Pins and areas on Mines' })).toBeInTheDocument()
    expect(screen.getByTestId('pin-shaft')).toBeInTheDocument()
    expect(screen.queryByTestId('pin-a')).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Click the map' }))
    expect(api.createPin).toHaveBeenCalledWith('map', { x: 10, y: 21, label: 'New pin', floorId: 'mines' })
  })

  it('opens a clicked pin, selects several with Shift and clears them with Esc', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('button', { name: 'Click Emberfall' }))
    expect(screen.getByRole('heading', { name: 'Edit pin' })).toBeInTheDocument()
    expect(screen.getByTestId('pin-a')).toHaveAttribute('data-selected', 'true')

    await user.click(screen.getByRole('button', { name: 'Shift-click Old tower' }))
    expect(screen.getByRole('heading', { name: '2 pins selected' })).toBeInTheDocument()
    expect(screen.getByTestId('pin-b')).toHaveAttribute('data-selected', 'true')

    await user.keyboard('{Escape}')
    expect(screen.queryByRole('heading', { name: '2 pins selected' })).not.toBeInTheDocument()
    expect(screen.getByTestId('pin-a')).toHaveAttribute('data-selected', 'false')
  })

  it('takes focus to the panel of a pin opened from the keyboard', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('button', { name: 'Press Enter on Old tower' }))
    const heading = screen.getByRole('heading', { name: 'Edit pin' })
    await waitFor(() => expect(heading).toHaveFocus())
    expect(screen.getByRole('textbox', { name: 'Label' })).toHaveValue('Old tower')
  })

  it('selects several pins and areas from the list with the keyboard', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('checkbox', { name: 'Select Emberfall' }))
    await user.click(screen.getByRole('checkbox', { name: 'Select Old tower' }))
    expect(screen.getByRole('heading', { name: '2 pins selected' })).toBeInTheDocument()
    // Pins and areas are selected together.
    await user.click(screen.getByRole('checkbox', { name: 'Select The Vale' }))
    expect(screen.getByRole('heading', { name: '2 pins and 1 area selected' })).toBeInTheDocument()
    expect(screen.getByTestId('area-vale')).toHaveAttribute('data-selected', 'true')
    await user.click(screen.getByRole('button', { name: 'Select none' }))
    expect(screen.queryByRole('heading', { name: /selected/ })).not.toBeInTheDocument()

    // "Select all" takes the areas too.
    await user.click(screen.getByRole('button', { name: 'Select all' }))
    expect(screen.getByRole('heading', { name: '2 pins and 1 area selected' })).toBeInTheDocument()
  })

  it('opens a pin from the list and goes back to it, keeping focus', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('button', { name: 'Old tower' }))
    const heading = screen.getByRole('heading', { name: 'Edit pin' })
    await waitFor(() => expect(heading).toHaveFocus())
    await user.click(screen.getByRole('button', { name: 'All pins and areas' }))
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Pins and areas on Base map' })).toHaveFocus(),
    )
  })

  it('saves a dragged pin, and puts it back if that fails', async () => {
    const user = userEvent.setup()
    api.updatePin.mockRejectedValue(new ApiRequestError(0, 'network', 'down'))
    const { client } = renderPage()
    await user.click(await screen.findByRole('button', { name: 'Drag Emberfall' }))
    expect(api.updatePin).toHaveBeenCalledWith('a', { x: 5, y: 6 })
    expect(
      await screen.findByText(
        /Couldn’t move the pin, so it’s back where it was\. The server could not be reached/,
      ),
    ).toBeInTheDocument()
    // Back on the canvas: the drag's hold is released (the cache never had the dragged place).
    expect(screen.getByTestId('pin-a')).toHaveAttribute('data-x', '100')
    const cached = client.getQueryData<MapView>(mapKeys.map(dmScope, 'map'))
    expect(cached?.pins?.find((pin) => pin.id === 'a')).toMatchObject({ x: 100, y: 50 })
  })

  it('keeps a dragged pin where it was put when an older read of the map answers', async () => {
    const user = userEvent.setup()
    let saved: (view: MapView) => void = () => undefined
    api.updatePin.mockReturnValue(new Promise<MapView>((resolve) => (saved = resolve)))
    const { client } = renderPage()
    const drag = await screen.findByRole('button', { name: 'Drag Emberfall' })
    // A read of the map that began before the drag (a poll, or a refetch after another write).
    let answer: (view: MapView) => void = () => undefined
    api.fetchMap.mockReturnValue(new Promise<MapView>((resolve) => (answer = resolve)))
    void client.refetchQueries({ queryKey: mapKeys.map(dmScope, 'map') })
    await user.click(drag)
    await act(async () => {
      answer(map)
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
    expect(screen.getByTestId('pin-a')).toHaveAttribute('data-x', '5')

    const moved = testMap({
      ...map,
      pins: (map.pins ?? []).map((pin) => (pin.id === 'a' ? { ...pin, x: 5, y: 6 } : pin)),
    })
    await act(async () => {
      saved(moved)
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
    expect(screen.getByTestId('pin-a')).toHaveAttribute('data-x', '5')
  })

  it('opens a pin from “Still hidden” on its floor', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('tab', { name: 'Still hidden' }))
    await user.click(screen.getByRole('button', { name: 'Open the hidden shaft' }))
    expect(screen.getByRole('tab', { name: 'Pins and areas' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByRole('radio', { name: 'Mines' })).toBeChecked()
    expect(screen.getByRole('textbox', { name: 'Label' })).toHaveValue('Shaft')
  })

  it('saves a pin description still waiting before leaving the editor', async () => {
    const user = userEvent.setup()
    const { router } = renderPage()
    await user.click(await screen.findByRole('button', { name: 'Click Emberfall' }))
    act(() => description.onChange(ruins))
    await user.click(screen.getByRole('link', { name: 'View map' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps/map'))
    expect(api.updatePin).toHaveBeenCalledWith('a', { description: ruins })
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
  })

  it('asks before leaving when a pin description couldn’t be saved', async () => {
    const user = userEvent.setup()
    api.updatePin.mockRejectedValue(new ApiRequestError(0, 'network', 'down'))
    const { router } = renderPage()
    await user.click(await screen.findByRole('button', { name: 'Click Emberfall' }))
    act(() => description.onChange(ruins))
    await waitFor(() => expect(api.updatePin).toHaveBeenCalledWith('a', { description: ruins }), {
      timeout: 3000,
    })
    await user.click(screen.getByRole('link', { name: 'View map' }))
    // Leaving tries the save once more before asking.
    const dialog = await screen.findByRole('dialog', { name: 'Leave without saving?' })
    expect(api.updatePin).toHaveBeenCalledTimes(2)
    expect(router.state.location.pathname).toBe('/')
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    expect(router.state.location.pathname).toBe('/')

    await user.click(screen.getByRole('link', { name: 'View map' }))
    await user.click(await screen.findByRole('button', { name: 'Leave anyway' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps/map'))
  })

  it('asks before leaving when a save still under way is refused', async () => {
    const user = userEvent.setup()
    let refuse: (error: unknown) => void = () => undefined
    api.updatePin.mockReturnValueOnce(new Promise<MapView>((_, reject) => (refuse = reject)))
    api.updatePin.mockRejectedValue(new ApiRequestError(0, 'network', 'down'))
    const { router } = renderPage()
    await user.click(await screen.findByRole('button', { name: 'Click Emberfall' }))
    act(() => description.onChange(ruins))
    await waitFor(() => expect(api.updatePin).toHaveBeenCalledTimes(1), { timeout: 3000 })
    await user.click(screen.getByRole('link', { name: 'View map' }))
    // The save in flight is refused while leaving waits for it.
    act(() => refuse(new ApiRequestError(0, 'network', 'down')))
    expect(await screen.findByRole('dialog', { name: 'Leave without saving?' })).toBeInTheDocument()
    expect(router.state.location.pathname).toBe('/')
    await user.click(screen.getByRole('button', { name: 'Leave anyway' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps/map'))
  })

  it('has the browser warn before the tab closes while a save waits', async () => {
    const user = userEvent.setup()
    let saved: (view: MapView) => void = () => undefined
    api.updatePin.mockReturnValue(new Promise<MapView>((resolve) => (saved = resolve)))
    const history = createBrowserHistory()
    renderPage(history)
    /** Whether the browser would ask before unloading the page. */
    const warns = () => {
      const event = new Event('beforeunload', { cancelable: true })
      window.dispatchEvent(event)
      return event.defaultPrevented
    }
    await user.click(await screen.findByRole('button', { name: 'Click Emberfall' }))
    expect(warns()).toBe(false)
    act(() => description.onChange(ruins))
    expect(warns()).toBe(true)
    // Sent, and still on its way.
    await waitFor(() => expect(api.updatePin).toHaveBeenCalled(), { timeout: 3000 })
    expect(warns()).toBe(true)
    await act(async () => {
      saved(map)
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
    expect(warns()).toBe(false)
    history.destroy()
  })

  it('previews the map as a player', async () => {
    const user = userEvent.setup()
    people.players = players
    const { router } = renderPage()
    await previewAs(user, 'Mira')
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps/map'))
    expect(window.sessionStorage.getItem('loreforge.viewAs')).toBe('mira')
  })

  it('asks before previewing when a save failed', async () => {
    const user = userEvent.setup()
    people.players = players
    api.updatePin.mockRejectedValue(new ApiRequestError(0, 'network', 'down'))
    const { router } = renderPage()
    await user.click(await screen.findByRole('button', { name: 'Click Emberfall' }))
    act(() => description.onChange(ruins))
    await waitFor(() => expect(api.updatePin).toHaveBeenCalled(), { timeout: 3000 })
    await previewAs(user, 'Mira')
    expect(await screen.findByRole('dialog', { name: 'Leave without saving?' })).toBeInTheDocument()
    expect(window.sessionStorage.getItem('loreforge.viewAs')).toBeNull()
    await user.click(screen.getByRole('button', { name: 'Leave anyway' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps/map'))
    expect(window.sessionStorage.getItem('loreforge.viewAs')).toBe('mira')
  })

  it('keeps what the layers panel is doing while another tab is open', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('tab', { name: 'Layers' }))
    await user.click(screen.getByRole('button', { name: 'Upload a layer image' }))
    await user.click(screen.getByRole('tab', { name: 'Pins and areas' }))
    expect(screen.queryByRole('button', { name: 'Upload a layer image' })).not.toBeInTheDocument()
    await user.click(screen.getByRole('tab', { name: 'Layers' }))
    expect(screen.getByText('Uploads under way: 1')).toBeVisible()
  })

  it('places the panels in tabs', async () => {
    const user = userEvent.setup()
    renderPage()
    const tabs = within(await screen.findByRole('tablist', { name: 'Edit the map' })).getAllByRole('tab')
    expect(tabs.map((tab) => tab.textContent)).toEqual([
      'Pins and areas',
      'Map',
      'Layers',
      'Groups',
      'Still hidden',
    ])
    await user.click(screen.getByRole('tab', { name: 'Map' }))
    expect(screen.getByText('Map settings panel')).toBeInTheDocument()
    await user.click(screen.getByRole('tab', { name: 'Groups' }))
    expect(screen.getByText('Groups panel')).toBeInTheDocument()
  })

  it('offers the tools, Pin first and chosen, the arrow keys moving between them', async () => {
    const user = userEvent.setup()
    renderPage()
    const tools = await screen.findByRole('group', { name: 'Tool' })
    expect(
      within(tools)
        .getAllByRole('radio')
        .map((radio) => radio.closest('label')?.title),
    ).toEqual(['Pin', 'Polygon', 'Rectangle', 'Circle'])
    expect(within(tools).getByRole('radio', { name: 'Pin' })).toBeChecked()
    expect(screen.getByRole('button', { name: 'Add pin in the centre' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Finish shape' })).not.toBeInTheDocument()

    await user.click(within(tools).getByRole('radio', { name: 'Pin' }))
    await user.keyboard('{ArrowRight}')
    expect(within(tools).getByRole('radio', { name: 'Polygon' })).toBeChecked()
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-tool', 'polygon')
    // A shape tool has its own controls; pins are added with the pin tool.
    expect(screen.getByText('Add pin in the centre').closest('button')).toBeDisabled()
    expect(screen.queryByRole('button', { name: 'Add pin in the centre' })).not.toBeInTheDocument()
    expect(screen.getByText('Click the map to set the first corner.')).toBeInTheDocument()
    await user.keyboard('{ArrowRight}')
    expect(screen.getByText('Click the map to set one corner.')).toBeInTheDocument()
  })

  it('draws a polygon and adds it as a DM-only area on the floor being edited, then opens it', async () => {
    const user = userEvent.setup()
    api.createArea.mockResolvedValue({
      id: 'new',
      map: withArea(testArea('new', { label: 'New area', floorId: 'mines' })),
    })
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Mines' }))
    await user.click(screen.getByRole('radio', { name: 'Polygon' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at A' }))
    expect(screen.getByText('1 corner set. Click to add the next one.')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Click the map at B' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at C' }))
    expect(screen.getByText(/^3 corners set\. Click to add more\./)).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Finish shape' }))

    // Rounded to whole pixels, and DM-only by default: no audience is sent (INV-6).
    expect(api.createArea).toHaveBeenCalledExactlyOnceWith('map', {
      shape: {
        kind: 'polygon',
        points: [
          { x: 100, y: 101 },
          { x: 300, y: 100 },
          { x: 200, y: 300 },
        ],
      },
      label: 'New area',
      floorId: 'mines',
    })
    const label = await screen.findByRole('textbox', { name: 'Label' })
    expect(screen.getByRole('heading', { name: 'Edit area' })).toBeInTheDocument()
    expect(label).toHaveValue('New area')
    await waitFor(() => expect(label).toHaveFocus())
    expect(screen.getByText('Added an area. Name it in the side panel.')).toBeInTheDocument()
    expect(screen.getByTestId('area-new')).toHaveAttribute('data-selected', 'true')
    // Back to the pin tool, so the new area's handles are in reach.
    expect(screen.getByRole('radio', { name: 'Pin' })).toBeChecked()
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', 'none')
    expect(screen.queryByRole('button', { name: 'Finish shape' })).not.toBeInTheDocument()
  })

  it('finishes a polygon on a double click and on Enter on the map', async () => {
    const user = userEvent.setup()
    api.createArea.mockResolvedValue({ id: 'new', map: withArea(testArea('new', { label: 'New area' })) })
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Polygon' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at A' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at B' }))
    // Too few corners: Enter does nothing yet.
    await user.click(screen.getByRole('button', { name: 'Press Enter on the map' }))
    expect(api.createArea).not.toHaveBeenCalled()
    await user.click(screen.getByRole('button', { name: 'Click the map at C' }))
    await user.click(screen.getByRole('button', { name: 'Double-click the map at C' }))
    expect(api.createArea).toHaveBeenCalledTimes(1)
    expect(api.createArea.mock.calls[0]?.[1]).toMatchObject({
      shape: {
        kind: 'polygon',
        points: [
          { x: 100, y: 101 },
          { x: 300, y: 100 },
          { x: 200, y: 300 },
        ],
      },
    })
    expect(await screen.findByRole('heading', { name: 'Edit area' })).toBeInTheDocument()
  })

  it('refuses a polygon whose corners lie on one line, and says so', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Polygon' }))
    // A, B and D lie on one line.
    for (const corner of ['A', 'B', 'D']) {
      await user.click(screen.getByRole('button', { name: `Click the map at ${corner}` }))
    }
    await user.click(screen.getByRole('button', { name: 'Finish shape' }))
    expect(api.createArea).not.toHaveBeenCalled()
    expect(
      screen.getByText(/All the corners lie on one line, so the shape has no area\./),
    ).toBeInTheDocument()
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', '3')
  })

  it('keeps a shape whose area couldn’t be added, and adds it on a second try', async () => {
    const user = userEvent.setup()
    api.createArea.mockRejectedValueOnce(new ApiRequestError(0, 'network', 'down'))
    api.createArea.mockResolvedValue({ id: 'new', map: withArea(testArea('new', { label: 'New area' })) })
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Rectangle' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at C' }))
    expect(screen.getByText('Click the opposite corner.')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Click the map at A' }))
    expect(api.createArea).toHaveBeenCalledWith('map', {
      shape: { kind: 'rectangle', x: 100, y: 101, width: 100, height: 199 },
      label: 'New area',
    })
    expect(
      await screen.findByText(
        /Couldn’t add the area\. Your shape is still on the map: finish it again to try once more\. The server could not be reached/,
      ),
    ).toBeInTheDocument()
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', '2')
    expect(screen.getByRole('radio', { name: 'Rectangle' })).toBeChecked()
    expect(screen.queryByRole('heading', { name: 'Edit area' })).not.toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Finish shape' }))
    expect(api.createArea).toHaveBeenCalledTimes(2)
    expect(await screen.findByRole('heading', { name: 'Edit area' })).toBeInTheDocument()
    expect(screen.getByRole('radio', { name: 'Pin' })).toBeChecked()
  })

  it('draws without a pointer: points go where the cross in the centre of the map is', async () => {
    const user = userEvent.setup()
    api.createArea.mockResolvedValue({ id: 'new', map: withArea(testArea('new', { label: 'New area' })) })
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Circle' }))
    const place = screen.getByRole('button', { name: 'Place a point in the centre' })
    act(() => place.focus())
    await user.keyboard('{Enter}')
    expect(screen.getByText('Click where the edge goes.')).toBeInTheDocument()
    // The map moved (with the arrow keys): the next point is 60 px further down.
    view.centre = { lat: -70, lng: 125 }
    await user.keyboard('{Enter}')
    expect(api.createArea).toHaveBeenCalledExactlyOnceWith('map', {
      shape: { kind: 'circle', x: 1000, y: 500, radius: 60 },
      label: 'New area',
    })
    expect(await screen.findByRole('heading', { name: 'Edit area' })).toBeInTheDocument()
  })

  it('cancels the shape with Esc first, then clears the selection, then goes back to the pin tool', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('button', { name: 'Click Emberfall' }))
    await user.click(screen.getByRole('radio', { name: 'Polygon' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at A' }))
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', '1')

    await user.keyboard('{Escape}')
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', '0')
    expect(screen.getByRole('heading', { name: 'Edit pin' })).toBeInTheDocument()
    await user.keyboard('{Escape}')
    expect(screen.queryByRole('heading', { name: 'Edit pin' })).not.toBeInTheDocument()
    expect(screen.getByRole('radio', { name: 'Polygon' })).toBeChecked()
    await user.keyboard('{Escape}')
    expect(screen.getByRole('radio', { name: 'Pin' })).toBeChecked()
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', 'none')
  })

  it('drops the shape when another floor is chosen, keeping the tool', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Circle' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at A' }))
    await user.click(screen.getByRole('radio', { name: 'Mines' }))
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', '0')
    expect(screen.getByRole('radio', { name: 'Circle' })).toBeChecked()
  })

  it('asks before leaving while a shape is half drawn', async () => {
    const user = userEvent.setup()
    const { router } = renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Polygon' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at A' }))
    await user.click(screen.getByRole('link', { name: 'View map' }))
    const dialog = await screen.findByRole('dialog', { name: 'Leave without saving?' })
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    expect(router.state.location.pathname).toBe('/')
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', '1')

    // With the shape dropped, nothing is left to ask about.
    await user.click(screen.getByRole('button', { name: 'Cancel shape' }))
    await user.click(screen.getByRole('link', { name: 'View map' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps/map'))
  })

  it('opens an area by its label, with focus on its panel from the keyboard', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('button', { name: 'Press Enter on the label of The Vale' }))
    const heading = screen.getByRole('heading', { name: 'Edit area' })
    await waitFor(() => expect(heading).toHaveFocus())
    expect(screen.getByRole('textbox', { name: 'Label' })).toHaveValue('The Vale')
    expect(screen.getByTestId('area-vale')).toHaveAttribute('data-selected', 'true')
    await user.click(screen.getByRole('button', { name: 'All pins and areas' }))
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Pins and areas on Base map' })).toHaveFocus(),
    )
    expect(screen.getByTestId('area-vale')).toHaveAttribute('data-selected', 'false')
  })

  it('saves an area’s label', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('button', { name: 'Click the label of The Vale' }))
    const label = screen.getByRole('textbox', { name: 'Label' })
    await user.clear(label)
    await user.type(label, 'The Old Vale{Enter}')
    expect(api.updateArea).toHaveBeenCalledExactlyOnceWith('vale', { label: 'The Old Vale' })
  })

  it('shows a reshaped area at once, and puts it back as it was if that fails', async () => {
    const user = userEvent.setup()
    let refuse: (error: unknown) => void = () => undefined
    api.updateArea.mockReturnValue(new Promise<MapView>((_, reject) => (refuse = reject)))
    const { client } = renderPage()
    await user.click(await screen.findByRole('button', { name: 'Click the label of The Vale' }))
    await user.click(screen.getByRole('button', { name: 'Drag a handle of The Vale' }))
    expect(api.updateArea).toHaveBeenCalledExactlyOnceWith('vale', { shape: reshaped.shape })
    // Held over the map, never written into the cache.
    expect(screen.getByTestId('area-vale')).toHaveAttribute('data-shape', JSON.stringify(reshaped.shape))
    const cached = () => client.getQueryData<MapView>(mapKeys.map(dmScope, 'map'))?.areas?.[0]?.shape
    expect(cached()).toEqual(testArea('vale').shape)

    await act(async () => {
      refuse(new ApiRequestError(422, 'invalid_shape', 'no', 'shape'))
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
    expect(screen.getByTestId('area-vale')).toHaveAttribute(
      'data-shape',
      JSON.stringify(testArea('vale').shape),
    )
    expect(
      screen.getByText(
        /^Couldn’t change the area, so it’s back as it was\. Keep the whole area on the map image/,
      ),
    ).toBeInTheDocument()
  })

  it('doesn’t send a reshape the server would refuse', async () => {
    const user = userEvent.setup()
    reshaped.shape = { kind: 'rectangle', x: 1900, y: 100, width: 300, height: 100 }
    renderPage()
    await user.click(await screen.findByRole('button', { name: 'Drag a handle of The Vale' }))
    expect(api.updateArea).not.toHaveBeenCalled()
    expect(screen.getByText(/^Couldn’t change the area, so it’s back as it was\./)).toBeInTheDocument()
  })

  it('opens an area from “Still hidden” on its floor, fitted into view, with the pin tool', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Polygon' }))
    await user.click(screen.getByRole('tab', { name: 'Still hidden' }))
    await user.click(screen.getByRole('button', { name: 'Open the hidden seam' }))
    expect(screen.getByRole('tab', { name: 'Pins and areas' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByRole('radio', { name: 'Mines' })).toBeChecked()
    expect(screen.getByRole('radio', { name: 'Pin' })).toBeChecked()
    const heading = screen.getByRole('heading', { name: 'Edit area' })
    await waitFor(() => expect(heading).toHaveFocus())
    expect(screen.getByRole('textbox', { name: 'Label' })).toHaveValue('Silver seam')
    // The circle's box, as Leaflet bounds (south-west, north-east), never closer than now.
    expect(view.fitted).toEqual([
      [
        [-650 / 8, 1450 / 8],
        [-550 / 8, 1550 / 8],
      ],
    ])
    expect(view.fitOptions).toEqual([expect.objectContaining({ padding: [32, 32], maxZoom: 3 })])
  })

  it('changes a mixed selection’s pins, then its areas', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('button', { name: 'Click Emberfall' }))
    await user.click(screen.getByRole('button', { name: 'Shift-click the label of The Vale' }))
    expect(screen.getByRole('heading', { name: '1 pin and 1 area selected' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Reveal to all players' }))
    await waitFor(() => expect(api.updateAreas).toHaveBeenCalled())
    expect(api.updatePins).toHaveBeenCalledWith('map', { pinIds: ['a'], audience: { kind: 'allPlayers' } })
    expect(api.updateAreas).toHaveBeenCalledWith('map', {
      areaIds: ['vale'],
      audience: { kind: 'allPlayers' },
    })
    expect(api.updatePins.mock.invocationCallOrder[0]).toBeLessThan(
      api.updateAreas.mock.invocationCallOrder[0] ?? 0,
    )
  })

  it('lists the areas with the pins, and opens one from the list', async () => {
    const user = userEvent.setup()
    renderPage()
    const list = await screen.findByRole('region', { name: 'Pins and areas on Base map' })
    expect(within(list).getByRole('region', { name: 'Areas' })).toHaveTextContent('The Vale')
    await user.click(within(list).getByRole('button', { name: 'The Vale' }))
    const heading = screen.getByRole('heading', { name: 'Edit area' })
    await waitFor(() => expect(heading).toHaveFocus())
    await user.click(screen.getByRole('button', { name: 'All pins and areas' }))
    await waitFor(() =>
      expect(screen.getByRole('heading', { name: 'Pins and areas on Base map' })).toHaveFocus(),
    )
  })

  it('goes back to the pin tool when an area is opened from the keyboard or from the list', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Polygon' }))
    await user.click(screen.getByRole('button', { name: 'Press Enter on the label of The Vale' }))
    expect(screen.getByRole('radio', { name: 'Pin' })).toBeChecked()
    await user.click(screen.getByRole('button', { name: 'All pins and areas' }))
    await user.click(screen.getByRole('radio', { name: 'Polygon' }))
    const list = screen.getByRole('region', { name: 'Pins and areas on Base map' })
    await user.click(within(list).getByRole('button', { name: 'The Vale' }))
    expect(screen.getByRole('radio', { name: 'Pin' })).toBeChecked()
  })

  it('keeps a half-drawn shape when an area is opened from the list', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Polygon' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at A' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at B' }))
    const list = screen.getByRole('region', { name: 'Pins and areas on Base map' })
    await user.click(within(list).getByRole('button', { name: 'The Vale' }))
    expect(screen.getByRole('heading', { name: 'Edit area' })).toBeInTheDocument()
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', '2')
    expect(screen.getByRole('radio', { name: 'Polygon' })).toBeChecked()
  })

  it('drops a half-drawn shape when the canvas follows a part to another floor', async () => {
    const user = userEvent.setup()
    renderPage()
    // The open area moved to another floor in its panel.
    await user.click(await screen.findByRole('button', { name: 'Click the label of The Vale' }))
    await user.click(screen.getByRole('radio', { name: 'Polygon' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at A' }))
    await user.selectOptions(screen.getByRole('combobox', { name: 'Floor' }), 'Mines')
    await waitFor(() => expect(screen.getByRole('radio', { name: 'Mines' })).toBeChecked())
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', '0')

    // A pin on another floor opened from "Still hidden".
    await user.click(screen.getByRole('radio', { name: 'Base map' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at A' }))
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', '1')
    await user.click(screen.getByRole('tab', { name: 'Still hidden' }))
    await user.click(screen.getByRole('button', { name: 'Open the hidden shaft' }))
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', '0')

    // An area on another floor opened from "Still hidden": with the shape dropped, the pin tool.
    await user.click(screen.getByRole('radio', { name: 'Base map' }))
    await user.click(screen.getByRole('button', { name: 'Click the map at A' }))
    await user.click(screen.getByRole('tab', { name: 'Still hidden' }))
    await user.click(screen.getByRole('button', { name: 'Open the hidden seam' }))
    expect(screen.getByRole('radio', { name: 'Mines' })).toBeChecked()
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', 'none')
    expect(screen.getByRole('radio', { name: 'Pin' })).toBeChecked()
  })

  it('keeps a shape that is being created: it can’t be cancelled any more', async () => {
    const user = userEvent.setup()
    api.createArea.mockReturnValue(new Promise(() => undefined))
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Polygon' }))
    for (const corner of ['A', 'B', 'C']) {
      await user.click(screen.getByRole('button', { name: `Click the map at ${corner}` }))
    }
    await user.click(screen.getByRole('button', { name: 'Finish shape' }))
    const cancel = screen.getByRole('button', { name: 'Cancel shape' })
    expect(cancel).toHaveAttribute('aria-disabled', 'true')
    await user.click(cancel)
    await user.keyboard('{Escape}')
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-points', '3')
    expect(api.createArea).toHaveBeenCalledTimes(1)
  })

  it('opens an area on the floor it was drawn on, should another one be chosen meanwhile', async () => {
    const user = userEvent.setup()
    let answer: (reply: { id: string; map: MapView }) => void = () => undefined
    api.createArea.mockReturnValue(new Promise((resolve) => (answer = resolve)))
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Polygon' }))
    for (const corner of ['A', 'B', 'C']) {
      await user.click(screen.getByRole('button', { name: `Click the map at ${corner}` }))
    }
    await user.click(screen.getByRole('button', { name: 'Finish shape' }))
    await user.click(screen.getByRole('radio', { name: 'Mines' }))
    await act(async () => {
      answer({ id: 'new', map: withArea(testArea('new', { label: 'New area' })) })
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
    expect(screen.getByRole('radio', { name: 'Base map' })).toBeChecked()
    expect(screen.getByTestId('area-new')).toHaveAttribute('data-selected', 'true')
    expect(screen.getByRole('heading', { name: 'Edit area' })).toBeInTheDocument()
    expect(screen.getByRole('radio', { name: 'Pin' })).toBeChecked()
  })

  it('says the first instruction where the hint was, and describes the map with it', async () => {
    const user = userEvent.setup()
    renderPage()
    const region = (await screen.findByText(/^Click the map to add a pin/)).closest('[aria-live="polite"]')
    expect(region).not.toBeNull()
    expect(screen.getByTestId('canvas')).toHaveAttribute('data-help')
    await user.click(screen.getByRole('radio', { name: 'Polygon' }))
    // The same live region, so the change is read out.
    expect(region).toHaveTextContent('Click the map to set the first corner.')
    const help = (screen.getByTestId('canvas').getAttribute('data-help') ?? '').split(' ')
    expect(help.map((id) => document.getElementById(id)?.textContent)).toEqual([
      'Click the map to set the first corner.',
      expect.stringMatching(/^With the keyboard, move the map with the arrow keys and press Space/),
    ])
  })

  it('takes focus to the pin tool when Esc goes back to it from the drawing bar', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('radio', { name: 'Polygon' }))
    act(() => screen.getByRole('button', { name: 'Place a point in the centre' }).focus())
    await user.keyboard('{Escape}')
    const pin = screen.getByRole('radio', { name: 'Pin' })
    expect(pin).toBeChecked()
    expect(pin).toHaveFocus()
  })

  describe('one queue for the canvas and the panels', () => {
    it('sends a panel’s save only once a reshape before it is answered', async () => {
      const user = userEvent.setup()
      let answer: (view: MapView) => void = () => undefined
      api.updateArea.mockReturnValueOnce(new Promise<MapView>((resolve) => (answer = resolve)))
      renderPage()
      await user.click(await screen.findByRole('button', { name: 'Click the label of The Vale' }))
      await user.click(screen.getByRole('button', { name: 'Drag a handle of The Vale' }))
      const label = screen.getByRole('textbox', { name: 'Label' })
      await user.clear(label)
      await user.type(label, 'The Old Vale{Enter}')
      expect(api.updateArea).toHaveBeenCalledTimes(1)
      await act(async () => {
        answer(map)
        await new Promise((resolve) => setTimeout(resolve, 0))
      })
      await waitFor(() => expect(api.updateArea).toHaveBeenCalledTimes(2))
      expect(api.updateArea).toHaveBeenLastCalledWith('vale', { label: 'The Old Vale' })
    })

    it('adds an area only once a pin drag before it is answered', async () => {
      const user = userEvent.setup()
      let answer: (view: MapView) => void = () => undefined
      api.updatePin.mockReturnValueOnce(new Promise<MapView>((resolve) => (answer = resolve)))
      api.createArea.mockResolvedValue({ id: 'new', map: withArea(testArea('new', { label: 'New area' })) })
      renderPage()
      await user.click(await screen.findByRole('button', { name: 'Drag Emberfall' }))
      await user.click(screen.getByRole('radio', { name: 'Polygon' }))
      for (const corner of ['A', 'B', 'C']) {
        await user.click(screen.getByRole('button', { name: `Click the map at ${corner}` }))
      }
      await user.click(screen.getByRole('button', { name: 'Finish shape' }))
      expect(api.createArea).not.toHaveBeenCalled()
      await act(async () => {
        answer(map)
        await new Promise((resolve) => setTimeout(resolve, 0))
      })
      await waitFor(() => expect(api.createArea).toHaveBeenCalledTimes(1))
    })

    it('sends a typed shape before a drag made after it, while an earlier save waits', async () => {
      const user = userEvent.setup()
      const bodies: unknown[] = []
      let answer: (view: MapView) => void = () => undefined
      api.updateArea.mockImplementation((_id: string, body: unknown) => {
        bodies.push(body)
        return bodies.length === 1
          ? new Promise<MapView>((resolve) => (answer = resolve))
          : Promise.resolve(map)
      })
      renderPage()
      await user.click(await screen.findByRole('button', { name: 'Click the label of The Vale' }))
      const label = screen.getByRole('textbox', { name: 'Label' })
      await user.clear(label)
      await user.type(label, 'The Old Vale{Enter}')
      const width = within(screen.getByRole('group', { name: 'Size' })).getByRole('textbox', {
        name: 'Width (px)',
      })
      await user.clear(width)
      await user.type(width, '250{Enter}')
      await user.click(screen.getByRole('button', { name: 'Drag a handle of The Vale' }))
      await act(async () => {
        answer(map)
        await new Promise((resolve) => setTimeout(resolve, 0))
      })
      await waitFor(() => expect(bodies).toHaveLength(3))
      // In the order they were made: the drag, made last, is what stands.
      expect(bodies).toEqual([
        { label: 'The Old Vale' },
        { shape: { kind: 'rectangle', x: 100, y: 100, width: 250, height: 100 } },
        { shape: RESHAPED },
      ])
    })

    it('builds a number typed on the shape typed before it, its save still under way', async () => {
      const user = userEvent.setup()
      let answer: (view: MapView) => void = () => undefined
      api.updateArea.mockReturnValueOnce(new Promise<MapView>((resolve) => (answer = resolve)))
      renderPage()
      await user.click(await screen.findByRole('button', { name: 'Click the label of The Vale' }))
      const topLeft = screen.getByRole('group', { name: 'Top-left corner' })
      const x = within(topLeft).getByRole('textbox', { name: 'From the left (px)' })
      const y = within(topLeft).getByRole('textbox', { name: 'From the top (px)' })
      await user.clear(x)
      await user.type(x, '150')
      await user.tab()
      const moved = { kind: 'rectangle', x: 150, y: 100, width: 200, height: 100 }
      // Shown at once, on the map too, as a drag is.
      expect(JSON.parse(screen.getByTestId('area-vale').getAttribute('data-shape') ?? '')).toEqual(moved)
      await user.clear(y)
      await user.type(y, '160')
      await user.tab()
      await act(async () => {
        answer(
          testMap({ ...map, areas: [testArea('vale', { label: 'The Vale', shape: moved as AreaShape })] }),
        )
        await new Promise((resolve) => setTimeout(resolve, 0))
      })
      await waitFor(() => expect(api.updateArea).toHaveBeenCalledTimes(2))
      expect(api.updateArea.mock.calls[1]?.[1]).toEqual({
        shape: { kind: 'rectangle', x: 150, y: 160, width: 200, height: 100 },
      })
    })
  })

  it('keeps focus in the corners when the last one’s row goes', async () => {
    const user = userEvent.setup()
    const field = testArea('field', {
      label: 'Field',
      shape: {
        kind: 'polygon',
        points: [
          { x: 500, y: 200 },
          { x: 1500, y: 200 },
          { x: 1500, y: 800 },
          { x: 500, y: 800 },
        ],
      },
    })
    api.fetchMap.mockResolvedValue(testMap({ ...map, areas: [field] }))
    api.updateArea.mockReturnValue(new Promise(() => undefined))
    renderPage()
    await user.click(await screen.findByRole('button', { name: 'Click the label of Field' }))
    await user.click(screen.getByText('Corners as numbers'))
    act(() => screen.getByRole('button', { name: 'Remove corner 4' }).focus())
    await user.keyboard('{Enter}')
    expect(api.updateArea).toHaveBeenCalledTimes(1)
    expect(screen.queryByRole('button', { name: 'Remove corner 4' })).not.toBeInTheDocument()
    const now = screen.getByRole('button', { name: 'Remove corner 3' })
    expect(now).toHaveFocus()
    // Three are left: it says why it can't remove more, and keeps focus.
    expect(now).toHaveAttribute('aria-disabled', 'true')
  })
})
