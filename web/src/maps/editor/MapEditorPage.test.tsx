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
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError } from '@/api/client'
import { mapKeys, type MapView, type PinView } from '@/api/maps'
import type { User } from '@/api/users'
import { setViewAs } from '@/api/viewer'

import { MapEditorPage } from './MapEditorPage'
import { dmScope, players, testFloor, testMap, testPin } from './testing'

const api = vi.hoisted(() => ({
  fetchMap: vi.fn(),
  createPin: vi.fn(),
  updatePin: vi.fn(),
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
// the map, and per pin a click, a Shift-click, Enter and a drag.
vi.mock('./EditorCanvas', async () => {
  const { pinsOn } = await import('./editorModel')
  return {
    EditorCanvas: ({
      map,
      floorId,
      selection,
      onMapClick,
      onActivate,
      onMove,
    }: {
      map: MapView
      floorId: string | null
      selection: { ids: ReadonlySet<string> }
      onMapClick: (x: number, y: number) => void
      onActivate: (pin: PinView, additive: boolean, keyboard: boolean) => void
      onMove: (pin: PinView, x: number, y: number) => void
    }) => (
      <div data-testid="canvas">
        <button type="button" onClick={() => onMapClick(10.4, 20.6)}>
          Click the map
        </button>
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
    ),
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
  StillHiddenPanel: ({ onSelectPin }: { onSelectPin: (id: string) => void }) => (
    <button type="button" onClick={() => onSelectPin('shaft')}>
      Open the hidden shaft
    </button>
  ),
}))

const map = testMap({
  layers: [testFloor('mines', { name: 'Mines' })],
  pins: [
    testPin('a', { label: 'Emberfall' }),
    testPin('b', { label: 'Old tower' }),
    testPin('shaft', { label: 'Shaft', floorId: 'mines' }),
  ],
})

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
    people.players = []
  })
  afterEach(() => setViewAs(null))

  it('shows the map’s title, a way to view it and the canvas', async () => {
    renderPage()
    expect(await screen.findByRole('heading', { level: 1, name: 'The Vale' })).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'View map' })).toHaveAttribute('href', '/maps/map')
    expect(screen.getByTestId('canvas')).toBeInTheDocument()
    expect(screen.getByRole('tab', { name: 'Pins' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByRole('heading', { name: 'Pins on Base map' })).toBeInTheDocument()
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
      screen.getByText('Upload the map image first. Then click the map to place pins.'),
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
    expect(screen.getByRole('heading', { name: 'Pins on Mines' })).toBeInTheDocument()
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

  it('selects several pins from the list with the keyboard', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('checkbox', { name: 'Select Emberfall' }))
    await user.click(screen.getByRole('checkbox', { name: 'Select Old tower' }))
    expect(screen.getByRole('heading', { name: '2 pins selected' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Select none' }))
    expect(screen.queryByRole('heading', { name: /selected/ })).not.toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Select all' }))
    expect(screen.getByRole('heading', { name: '2 pins selected' })).toBeInTheDocument()
  })

  it('opens a pin from the list and goes back to it, keeping focus', async () => {
    const user = userEvent.setup()
    renderPage()
    await user.click(await screen.findByRole('button', { name: 'Old tower' }))
    const heading = screen.getByRole('heading', { name: 'Edit pin' })
    await waitFor(() => expect(heading).toHaveFocus())
    await user.click(screen.getByRole('button', { name: 'All pins' }))
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Pins on Base map' })).toHaveFocus())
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
    expect(screen.getByRole('tab', { name: 'Pins' })).toHaveAttribute('aria-selected', 'true')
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
    await user.click(screen.getByRole('tab', { name: 'Pins' }))
    expect(screen.queryByRole('button', { name: 'Upload a layer image' })).not.toBeInTheDocument()
    await user.click(screen.getByRole('tab', { name: 'Layers' }))
    expect(screen.getByText('Uploads under way: 1')).toBeVisible()
  })

  it('places the panels in tabs', async () => {
    const user = userEvent.setup()
    renderPage()
    const tabs = within(await screen.findByRole('tablist', { name: 'Edit the map' })).getAllByRole('tab')
    expect(tabs.map((tab) => tab.textContent)).toEqual(['Pins', 'Map', 'Layers', 'Groups', 'Still hidden'])
    await user.click(screen.getByRole('tab', { name: 'Map' }))
    expect(screen.getByText('Map settings panel')).toBeInTheDocument()
    await user.click(screen.getByRole('tab', { name: 'Groups' }))
    expect(screen.getByText('Groups panel')).toBeInTheDocument()
  })
})
