import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { JSONContent } from '@tiptap/core'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError } from '@/api/client'
import type { MapView, MapViewport } from '@/api/maps'
import type { User } from '@/api/users'
import { ALL_PLAYERS, playersAudience } from '@/lib/audience'

import { UnsavedChangesGuard } from '../UnsavedChangesGuard'
import { dmMap } from './fixtures'
import { MapSettingsPanel } from './MapSettingsPanel'

const api = vi.hoisted(() => ({ updateMap: vi.fn(), deleteMap: vi.fn() }))
vi.mock('@/api/maps', async (original) => ({ ...(await original<typeof import('@/api/maps')>()), ...api }))

const mira = { id: 'mira', displayName: 'Mira', role: 'player', active: true } as User
vi.mock('@/api/users', () => ({
  usePlayers: () => ({ players: [mira], names: new Map([['mira', 'Mira']]) }),
}))

// TipTap needs a real layout engine. The stand-in hands the test what the editor would use.
const editor = vi.hoisted(() => {
  const standIn: {
    onChange: (doc: JSONContent) => void
    profile: string | undefined
    toolbarClassName: string | undefined
  } = {
    onChange: () => undefined,
    profile: undefined,
    toolbarClassName: undefined,
  }
  return standIn
})
vi.mock('@/editor/RichTextEditor', async () => {
  const { useLayoutEffect } = await import('react')
  return {
    RichTextEditor: ({
      onChange,
      profile,
      toolbarClassName,
    }: {
      onChange: (doc: JSONContent) => void
      profile?: string
      toolbarClassName?: string
    }) => {
      useLayoutEffect(() => {
        editor.onChange = onChange
        editor.profile = profile
        editor.toolbarClassName = toolbarClassName
      })
      return null
    },
  }
})

function renderPanel(map: MapView, currentView: () => MapViewport | null = () => null) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  client.setQueryData(['v', 'dm', 'map', map.id], map)
  const onChanged = vi.fn()
  // Inside the editor's unsaved-changes guard, as on the page.
  const root = createRootRoute({
    component: () => (
      <UnsavedChangesGuard>
        <MapSettingsPanel map={map} onChanged={onChanged} currentView={currentView} />
      </UnsavedChangesGuard>
    ),
  })
  const router = createRouter({
    routeTree: root,
    history: createMemoryHistory({ initialEntries: ['/maps/m1/edit'] }),
  })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return { onChanged, router, client }
}

describe('MapSettingsPanel', () => {
  beforeEach(() => {
    api.updateMap.mockReset()
    api.deleteMap.mockReset()
    api.updateMap.mockImplementation(() => Promise.resolve(dmMap()))
  })

  it('saves a new title after a pause and says so', async () => {
    const reply = dmMap({ title: 'The Vale' })
    api.updateMap.mockResolvedValue(reply)
    const { onChanged } = renderPanel(dmMap())
    const title = await screen.findByRole('textbox', { name: 'Title' })
    await userEvent.clear(title)
    await userEvent.type(title, 'The Vale')
    expect(screen.getByText('Unsaved changes')).toHaveAttribute('role', 'status')
    await waitFor(() => expect(api.updateMap).toHaveBeenCalledWith('m1', { title: 'The Vale' }), {
      timeout: 3000,
    })
    expect(api.updateMap).toHaveBeenCalledTimes(1)
    await waitFor(() => expect(onChanged).toHaveBeenCalledWith(reply))
    expect(screen.getByText('Saved')).toBeInTheDocument()
  })

  it('never saves a blank title', async () => {
    renderPanel(dmMap())
    const title = await screen.findByRole('textbox', { name: 'Title' })
    await userEvent.clear(title)
    expect(screen.getByText(/Give the map a title/)).toBeInTheDocument()
    await new Promise((resolve) => setTimeout(resolve, 1500))
    expect(api.updateMap).not.toHaveBeenCalled()
  })

  it('saves the description, with the map profile', async () => {
    renderPanel(dmMap())
    await screen.findByRole('textbox', { name: 'Title' })
    expect(editor.profile).toBe('map')
    const doc = { type: 'doc', content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Hills' }] }] }
    editor.onChange(doc)
    await waitFor(() => expect(api.updateMap).toHaveBeenCalledWith('m1', { description: doc }), {
      timeout: 3000,
    })
  })

  it('keeps the description’s toolbar below the app header until the panel scrolls on its own', async () => {
    renderPanel(dmMap())
    await screen.findByRole('textbox', { name: 'Title' })
    // Below xl the page scrolls, under the sticky 3.5rem header; from xl the side column does.
    expect(editor.toolbarClassName).toBe('top-14 xl:top-0')
  })

  it('saves a scale typed with a comma, and clears the base label when emptied', async () => {
    renderPanel(dmMap({ baseLabel: 'Surface' }))
    await userEvent.type(await screen.findByRole('textbox', { name: 'Distance per pixel' }), '0,5')
    await userEvent.type(screen.getByRole('textbox', { name: 'Unit' }), 'miles')
    await userEvent.clear(screen.getByRole('textbox', { name: 'Name of the base image' }))
    await waitFor(
      () =>
        expect(api.updateMap).toHaveBeenCalledWith('m1', {
          baseLabel: null,
          scale: { distance: 0.5, unit: 'miles' },
        }),
      { timeout: 3000 },
    )
  })

  it('explains a half-typed scale once the field is left', async () => {
    renderPanel(dmMap())
    await userEvent.type(await screen.findByRole('textbox', { name: 'Distance per pixel' }), '2')
    await userEvent.tab()
    expect(screen.getByText(/Give a distance above zero/)).toBeInTheDocument()
    expect(screen.getByRole('textbox', { name: 'Distance per pixel' })).toHaveAttribute(
      'aria-invalid',
      'true',
    )
  })

  it('reveals the map to all players in one click', async () => {
    const reply = dmMap({}, { audience: ALL_PLAYERS, effectiveAudience: ALL_PLAYERS })
    api.updateMap.mockResolvedValue(reply)
    const { onChanged } = renderPanel(dmMap())
    await userEvent.click(await screen.findByRole('button', { name: 'Reveal map to all players' }))
    await waitFor(() => expect(onChanged).toHaveBeenCalledWith(reply))
    expect(api.updateMap).toHaveBeenCalledWith('m1', { audience: ALL_PLAYERS })
    // Shown as chosen right away.
    expect(screen.getByRole('radio', { name: 'All players' })).toBeChecked()
  })

  it('chooses specific players, and shows when the universe narrows the map', async () => {
    renderPanel(dmMap({}, { universeAudience: playersAudience(['mira']) }))
    await userEvent.click(await screen.findByRole('radio', { name: 'All players' }))
    expect(screen.getByText(/Effectively visible to Mira/)).toBeInTheDocument()
    await userEvent.click(screen.getByRole('radio', { name: 'Specific players' }))
    await userEvent.click(screen.getByRole('checkbox', { name: 'Mira' }))
    await waitFor(() =>
      expect(api.updateMap).toHaveBeenLastCalledWith('m1', { audience: playersAudience(['mira']) }),
    )
  })

  it('stores the current view as the default view, and resets it', async () => {
    const view = { x: 100, y: 50, zoom: -1 }
    const { onChanged } = renderPanel(dmMap({ defaultView: { x: 1, y: 1, zoom: 0 } }), () => view)
    expect(await screen.findByText('The map opens on the view you saved.')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Use the current view' }))
    await waitFor(() => expect(api.updateMap).toHaveBeenCalledWith('m1', { defaultView: view }))
    await userEvent.click(screen.getByRole('button', { name: 'Reset the default view' }))
    await waitFor(() => expect(api.updateMap).toHaveBeenCalledWith('m1', { defaultView: null }))
    expect(onChanged).toHaveBeenCalledTimes(2)
  })

  it('needs an image before a default view', async () => {
    renderPanel(dmMap({ image: null }))
    expect(await screen.findByText(/Upload the map’s image first/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Use the current view' })).toBeDisabled()
  })

  it('removes the region or site the map shows', async () => {
    renderPanel(
      dmMap(
        { depicts: { id: 'r1', title: 'The Vale', slug: 'the-vale', kind: 'region' } },
        { depictsPageId: 'r1' },
      ),
    )
    await userEvent.click(
      await screen.findByRole('button', { name: 'Remove The Vale as the place this map shows' }),
    )
    await waitFor(() => expect(api.updateMap).toHaveBeenCalledWith('m1', { depictsPageId: null }))
    // The button went with the page; focus moves to the search for another.
    expect(screen.getByRole('textbox', { name: 'Region or site it shows' })).toHaveFocus()
  })

  it('picks another region or site, or keeps the one it has', async () => {
    const { client } = renderPanel(
      dmMap(
        { depicts: { id: 'r1', title: 'The Vale', slug: 'the-vale', kind: 'region' } },
        { depictsPageId: 'r1' },
      ),
    )
    client.setQueryData(
      ['v', 'dm', 'search', 'Ember', null],
      [{ id: 's1', title: 'Emberfall', slug: 'emberfall', kind: 'site', universeId: 'u1' }],
    )
    await userEvent.click(await screen.findByRole('button', { name: 'Choose another' }))
    expect(screen.getByRole('textbox', { name: 'Region or site it shows' })).toHaveFocus()
    await userEvent.click(screen.getByRole('button', { name: 'Keep The Vale' }))
    expect(screen.getByRole('button', { name: 'Remove The Vale as the place this map shows' })).toHaveFocus()
    expect(api.updateMap).not.toHaveBeenCalled()

    await userEvent.click(screen.getByRole('button', { name: 'Choose another' }))
    await userEvent.type(screen.getByRole('textbox', { name: 'Region or site it shows' }), 'Ember')
    await userEvent.click(screen.getByRole('button', { name: /Emberfall/ }))
    await waitFor(() => expect(api.updateMap).toHaveBeenCalledWith('m1', { depictsPageId: 's1' }))
    expect(
      screen.getByRole('button', { name: 'Remove Emberfall as the place this map shows' }),
    ).toBeInTheDocument()
  })

  it('shows an error at the field it is about', async () => {
    api.updateMap.mockRejectedValue(new ApiRequestError(422, 'invalid_base_label', 'bad', 'baseLabel'))
    renderPanel(dmMap())
    await userEvent.type(await screen.findByRole('textbox', { name: 'Name of the base image' }), 'Ground')
    await waitFor(() => expect(screen.getByText(/at most 100 characters on one line/)).toBeInTheDocument(), {
      timeout: 3000,
    })
    expect(screen.getByText('Not saved')).toBeInTheDocument()
  })

  it('deletes the map after confirming, then goes to the maps list', async () => {
    api.deleteMap.mockResolvedValue(undefined)
    const { router } = renderPanel(dmMap())
    await userEvent.click(await screen.findByRole('button', { name: 'Delete map' }))
    const dialog = screen.getByRole('dialog', { name: 'Delete Map of the Vale?' })
    expect(dialog).toHaveTextContent('groups, pins, areas and images')
    await userEvent.click(within(dialog).getByRole('button', { name: 'Delete map' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps'))
    expect(api.deleteMap).toHaveBeenCalledWith('m1')
    expect(api.updateMap).not.toHaveBeenCalled()
  })

  it('saves what was typed before the editor is left', async () => {
    const { router } = renderPanel(dmMap())
    await userEvent.type(await screen.findByRole('textbox', { name: 'Title' }), '!')
    await router.navigate({ to: '/maps' })
    expect(api.updateMap).toHaveBeenCalledWith('m1', { title: 'Map of the Vale!' })
    expect(router.state.location.pathname).toBe('/maps')
  })

  it('asks before leaving when the settings couldn’t be saved', async () => {
    api.updateMap.mockRejectedValue(new ApiRequestError(0, 'network', 'down'))
    const { router } = renderPanel(dmMap())
    await userEvent.type(await screen.findByRole('textbox', { name: 'Title' }), '!')
    void router.navigate({ to: '/maps' })
    const dialog = await screen.findByRole('dialog', { name: 'Leave without saving?' })
    expect(api.updateMap).toHaveBeenCalledWith('m1', { title: 'Map of the Vale!' })
    expect(router.state.location.pathname).toBe('/maps/m1/edit')
    await userEvent.click(within(dialog).getByRole('button', { name: 'Leave anyway' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps'))
  })

  it('leaves for the maps list after a delete, even with a save still under way', async () => {
    api.updateMap.mockReturnValue(new Promise(() => undefined))
    api.deleteMap.mockResolvedValue(undefined)
    const { router } = renderPanel(dmMap())
    await userEvent.type(await screen.findByRole('textbox', { name: 'Title' }), '!')
    await waitFor(() => expect(api.updateMap).toHaveBeenCalled(), { timeout: 3000 })
    await userEvent.click(screen.getByRole('button', { name: 'Delete map' }))
    const dialog = screen.getByRole('dialog', { name: 'Delete Map of the Vale?' })
    await userEvent.click(within(dialog).getByRole('button', { name: 'Delete map' }))
    await waitFor(() => expect(router.state.location.pathname).toBe('/maps'))
    expect(screen.queryByRole('dialog', { name: 'Leave without saving?' })).not.toBeInTheDocument()
  })
})
