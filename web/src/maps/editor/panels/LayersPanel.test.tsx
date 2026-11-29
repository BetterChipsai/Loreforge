import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { LayerView, MapView } from '@/api/maps'
import { ALL_PLAYERS, DM_ONLY } from '@/lib/audience'

import { area, dmMap, layer, pin } from './fixtures'
import { LayersPanel } from './LayersPanel'

const api = vi.hoisted(() => ({
  createLayer: vi.fn(),
  updateLayer: vi.fn(),
  deleteLayer: vi.fn(),
  orderLayers: vi.fn(),
  uploadLayerImage: vi.fn(),
  readMap: vi.fn(),
}))
vi.mock('@/api/maps', async (original) => {
  const real = await original<typeof import('@/api/maps')>()
  return {
    ...real,
    ...api,
    // Reading the map goes to the stand-in, under the real key.
    mapQuery: (viewer: Parameters<typeof real.mapQuery>[0], id: string) => ({
      queryKey: real.mapKeys.map(viewer, id),
      queryFn: () => api.readMap(id) as Promise<MapView>,
    }),
  }
})
vi.mock('@/api/users', () => ({ usePlayers: () => ({ players: [], names: new Map() }) }))

function renderPanel(map: MapView) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  client.setQueryData(['v', 'dm', 'map', map.id], map)
  const onChanged = vi.fn()
  render(
    <QueryClientProvider client={client}>
      <LayersPanel map={map} onChanged={onChanged} />
    </QueryClientProvider>,
  )
  return { onChanged, client }
}

const ready = { id: 'i1', width: 2000, height: 1000, format: 'png' as const, nativeZoom: 3, tiled: false }
const mines = layer('f1', 'floor', 'Mines', { image: ready })
const cellar = layer('f2', 'floor', 'Cellar')
const borders = layer('o1', 'overlay', 'Borders', { opacity: 0.6 })

function withPending(base: LayerView, pending: NonNullable<LayerView['dm']>['pendingImage']): LayerView {
  return { ...base, dm: { audience: DM_ONLY, effectiveAudience: DM_ONLY, pendingImage: pending } }
}

describe('LayersPanel', () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset()
  })

  it('invites the first floor or overlay when there is none', () => {
    renderPanel(dmMap())
    expect(screen.getByText(/No floors or overlays yet/)).toBeInTheDocument()
  })

  it('lists floors and overlays apart, each in order', () => {
    renderPanel(dmMap({ layers: [mines, borders, cellar] }))
    const floors = screen.getByRole('region', { name: 'Floors' })
    const names = within(floors)
      .getAllByRole('textbox')
      .map((input) => (input as HTMLInputElement).value)
    expect(names).toEqual(['Mines', 'Cellar'])
    expect(
      within(screen.getByRole('region', { name: 'Overlays' })).getByDisplayValue('Borders'),
    ).toBeInTheDocument()
  })

  it('adds a DM-only overlay', async () => {
    const reply = dmMap({ layers: [borders] })
    api.createLayer.mockResolvedValue({ id: 'o1', map: reply })
    const { onChanged } = renderPanel(dmMap())
    const form = screen.getByRole('form', { name: 'Add a floor or overlay' })
    await userEvent.click(within(form).getByRole('radio', { name: 'Overlay' }))
    await userEvent.type(within(form).getByRole('textbox', { name: 'Name' }), 'Borders')
    await userEvent.click(within(form).getByRole('button', { name: 'Add' }))
    await waitFor(() => expect(onChanged).toHaveBeenCalledWith(reply))
    expect(api.createLayer).toHaveBeenCalledWith('m1', {
      kind: 'overlay',
      name: 'Borders',
      audience: DM_ONLY,
    })
    expect(within(form).getByRole('status')).toHaveTextContent('Added Borders. Upload its image next.')
  })

  it('moves a floor among the floors, keeping every layer in the order', async () => {
    api.orderLayers.mockResolvedValue(dmMap({ layers: [cellar, borders, mines] }))
    renderPanel(dmMap({ layers: [mines, borders, cellar] }))
    await userEvent.click(screen.getByRole('button', { name: 'Move Mines down' }))
    await waitFor(() => expect(api.orderLayers).toHaveBeenCalledWith('m1', ['f2', 'o1', 'f1']))
  })

  it('moves a floor twice when Move is pressed twice before the first reply', async () => {
    const vault = layer('f3', 'floor', 'Vault')
    const replies: ((view: MapView) => void)[] = []
    api.orderLayers.mockImplementation(() => new Promise<MapView>((resolve) => replies.push(resolve)))
    renderPanel(dmMap({ layers: [mines, cellar, vault] }))
    const down = screen.getByRole('button', { name: 'Move Mines down' })
    await userEvent.click(down)
    await userEvent.click(down)
    await waitFor(() => expect(api.orderLayers).toHaveBeenCalledTimes(1))
    expect(api.orderLayers).toHaveBeenLastCalledWith('m1', ['f2', 'f1', 'f3'])
    replies[0]?.(dmMap({ layers: [cellar, mines, vault] }))
    // The second move starts from where the first left Mines.
    await waitFor(() => expect(api.orderLayers).toHaveBeenCalledTimes(2))
    expect(api.orderLayers).toHaveBeenLastCalledWith('m1', ['f2', 'f3', 'f1'])
    replies[1]?.(dmMap({ layers: [cellar, vault, mines] }))
  })

  it('renames a layer with Enter, and Escape brings the name back', async () => {
    api.updateLayer.mockResolvedValue(dmMap({ layers: [{ ...mines, name: 'Deep mines' }] }))
    renderPanel(dmMap({ layers: [mines] }))
    const name = screen.getByRole('textbox', { name: 'Name of Mines' })
    await userEvent.clear(name)
    await userEvent.type(name, 'Deep mines{Enter}')
    await waitFor(() => expect(api.updateLayer).toHaveBeenCalledWith('f1', { name: 'Deep mines' }))
    await userEvent.clear(name)
    await userEvent.keyboard('{Escape}')
    expect(name).toHaveValue('Mines')
  })

  it('uploads an image, then reads the map to show its progress', async () => {
    const processing = dmMap({
      layers: [withPending(cellar, { id: 'n1', status: 'processing', progress: 30, width: 1, height: 1 })],
    })
    api.uploadLayerImage.mockResolvedValue({ id: 'n1', status: 'processing', width: 1, height: 1 })
    api.readMap.mockResolvedValue(processing)
    const { onChanged } = renderPanel(dmMap({ layers: [cellar] }))
    expect(screen.getByText(/No image yet/)).toBeInTheDocument()
    const file = new File(['png'], 'cellar.png', { type: 'image/png' })
    await userEvent.upload(screen.getByLabelText('Image file for Cellar'), file)
    await waitFor(() => expect(onChanged).toHaveBeenCalledWith(processing))
    expect(api.uploadLayerImage).toHaveBeenCalledWith('f2', file)
  })

  it('says why the server refused an upload, at the layer', async () => {
    const { ApiRequestError } = await import('@/api/client')
    api.uploadLayerImage.mockRejectedValue(new ApiRequestError(413, 'upload_too_large', 'too large'))
    const { onChanged } = renderPanel(dmMap({ layers: [mines, cellar] }))
    const file = new File(['png'], 'huge.png', { type: 'image/png' })
    await userEvent.upload(screen.getByLabelText('Image file for Cellar'), file)
    expect(await screen.findByRole('alert')).toHaveTextContent('larger than this server accepts')
    expect(onChanged).not.toHaveBeenCalled()
  })

  it('refuses a file that isn’t an image before uploading', async () => {
    renderPanel(dmMap({ layers: [cellar] }))
    const file = new File(['%PDF'], 'notes.pdf', { type: 'application/pdf' })
    await userEvent.upload(screen.getByLabelText('Image file for Cellar'), file, { applyAccept: false })
    expect(screen.getByRole('alert')).toHaveTextContent('PNG, JPEG, WebP or GIF')
    expect(api.uploadLayerImage).not.toHaveBeenCalled()
  })

  it('shows progress and keeps reading the map while an image is processed', async () => {
    const map = dmMap({
      layers: [withPending(mines, { id: 'n1', status: 'processing', progress: 40, width: 1, height: 1 })],
    })
    api.readMap.mockResolvedValue(map)
    renderPanel(map)
    // Announced once (not every percent), and shown.
    const announced = screen.getAllByText('Preparing the new image…')
    expect(announced.find((node) => node.getAttribute('aria-live') === 'polite')).toBeDefined()
    expect(screen.getByRole('progressbar', { name: 'Preparing the new image…' })).toHaveValue(40)
    expect(screen.getByText('40 % done')).toBeInTheDocument()
    await waitFor(() => expect(api.readMap).toHaveBeenCalledWith('m1'), { timeout: 3000 })
  })

  it('says why a new image failed', () => {
    renderPanel(
      dmMap({
        layers: [
          withPending(mines, {
            id: 'n1',
            status: 'failed',
            error: 'map_image_too_large',
            width: 1,
            height: 1,
          }),
        ],
      }),
    )
    expect(screen.getByRole('alert')).toHaveTextContent(
      'The new image couldn’t be used. That map image is too large.',
    )
    // The old image stays meanwhile.
    expect(screen.getByText('2000 × 1000 px')).toBeInTheDocument()
  })

  it('saves an overlay’s opacity once the slider rests', async () => {
    api.updateLayer.mockResolvedValue(dmMap({ layers: [{ ...borders, opacity: 0.35 }] }))
    renderPanel(dmMap({ layers: [borders] }))
    const slider = screen.getByRole('slider', { name: 'Opacity' })
    expect(slider).toHaveValue('60')
    fireEvent.change(slider, { target: { value: '30' } })
    fireEvent.change(slider, { target: { value: '35' } })
    expect(screen.getByText('35 %')).toBeInTheDocument()
    await waitFor(() => expect(api.updateLayer).toHaveBeenCalledWith('o1', { opacity: 0.35 }))
    expect(api.updateLayer).toHaveBeenCalledTimes(1)
  })

  it('opens the map on a floor', async () => {
    api.updateLayer.mockResolvedValue(dmMap({ layers: [{ ...mines, defaultOn: true }] }))
    renderPanel(dmMap({ layers: [mines] }))
    const opens = screen.getByRole('group', { name: 'The map opens on' })
    expect(within(opens).getByRole('radio', { name: 'Base map' })).toBeChecked()
    await userEvent.click(within(opens).getByRole('radio', { name: 'Mines' }))
    await waitFor(() => expect(api.updateLayer).toHaveBeenCalledWith('f1', { defaultOn: true }))
    expect(within(opens).getByRole('radio', { name: 'Mines' })).toBeChecked()
  })

  it('opens the map on one floor only: choosing another turns the first off first', async () => {
    const minesOn = { ...mines, defaultOn: true }
    api.updateLayer
      .mockResolvedValueOnce(dmMap({ layers: [mines, cellar] }))
      .mockResolvedValueOnce(dmMap({ layers: [mines, { ...cellar, defaultOn: true }] }))
    renderPanel(dmMap({ layers: [minesOn, cellar] }))
    const opens = screen.getByRole('group', { name: 'The map opens on' })
    expect(within(opens).getByRole('radio', { name: 'Mines' })).toBeChecked()
    // No floor has a box of its own to tick.
    expect(screen.queryByRole('checkbox', { name: /Open the map/ })).not.toBeInTheDocument()

    await userEvent.click(within(opens).getByRole('radio', { name: 'Cellar' }))
    await waitFor(() => expect(api.updateLayer).toHaveBeenCalledTimes(2))
    expect(api.updateLayer.mock.calls).toEqual([
      ['f1', { defaultOn: false }],
      ['f2', { defaultOn: true }],
    ])
    expect(within(opens).getByRole('radio', { name: 'Cellar' })).toBeChecked()
  })

  it('opens the map on the base image again', async () => {
    api.updateLayer.mockResolvedValue(dmMap({ layers: [mines, cellar] }))
    // Two floors marked (as saved before only one could be): the base turns both off.
    renderPanel(
      dmMap({
        layers: [
          { ...mines, defaultOn: true },
          { ...cellar, defaultOn: true },
        ],
      }),
    )
    const opens = screen.getByRole('group', { name: 'The map opens on' })
    await userEvent.click(within(opens).getByRole('radio', { name: 'Base map' }))
    await waitFor(() => expect(api.updateLayer).toHaveBeenCalledTimes(2))
    expect(api.updateLayer.mock.calls).toEqual([
      ['f1', { defaultOn: false }],
      ['f2', { defaultOn: false }],
    ])
  })

  it('doesn’t turn the chosen floor on when turning another off failed', async () => {
    const { ApiRequestError } = await import('@/api/client')
    api.updateLayer.mockRejectedValue(new ApiRequestError(0, 'network', 'down'))
    renderPanel(dmMap({ layers: [{ ...mines, defaultOn: true }, cellar] }))
    const opens = screen.getByRole('group', { name: 'The map opens on' })
    await userEvent.click(within(opens).getByRole('radio', { name: 'Cellar' }))
    expect(await within(opens).findByRole('alert')).toHaveTextContent('could not be reached')
    expect(api.updateLayer).toHaveBeenCalledTimes(1)
    expect(within(opens).getByRole('radio', { name: 'Mines' })).toBeChecked()
  })

  it('reveals a layer to all players', async () => {
    api.updateLayer.mockResolvedValue(dmMap())
    renderPanel(dmMap({ layers: [mines] }))
    await userEvent.click(screen.getByRole('button', { name: 'Reveal to all players' }))
    await waitFor(() => expect(api.updateLayer).toHaveBeenCalledWith('f1', { audience: ALL_PLAYERS }))
  })

  it('warns that deleting a floor deletes its pins', async () => {
    const reply = dmMap()
    api.deleteLayer.mockResolvedValue(reply)
    const { onChanged } = renderPanel(
      dmMap({
        layers: [mines],
        pins: [
          pin('p1', 'Shaft', { floorId: 'f1' }),
          pin('p2', 'Vein', { floorId: 'f1' }),
          pin('p3', 'Town'),
        ],
      }),
    )
    await userEvent.click(screen.getByRole('button', { name: 'Delete Mines' }))
    const dialog = screen.getByRole('dialog', { name: 'Delete Mines?' })
    expect(dialog).toHaveTextContent('and so are the 2 pins on it')
    await userEvent.click(within(dialog).getByRole('button', { name: 'Delete Mines' }))
    await waitFor(() => expect(onChanged).toHaveBeenCalledWith(reply))
    expect(api.deleteLayer).toHaveBeenCalledWith('f1')
  })

  it('warns that deleting a floor deletes its areas, and its pins and areas', async () => {
    renderPanel(
      dmMap({
        layers: [mines],
        areas: [
          area('a1', 'Vein', { floorId: 'f1' }),
          area('a2', 'Seam', { floorId: 'f1' }),
          area('a3', 'Vale'),
        ],
      }),
    )
    await userEvent.click(screen.getByRole('button', { name: 'Delete Mines' }))
    expect(screen.getByRole('dialog', { name: 'Delete Mines?' })).toHaveTextContent(
      'and so are the 2 areas on it',
    )
    cleanup()

    renderPanel(
      dmMap({
        layers: [mines],
        pins: [pin('p1', 'Shaft', { floorId: 'f1' }), pin('p2', 'Vein', { floorId: 'f1' })],
        areas: [area('a1', 'Seam', { floorId: 'f1' })],
      }),
    )
    await userEvent.click(screen.getByRole('button', { name: 'Delete Mines' }))
    expect(screen.getByRole('dialog', { name: 'Delete Mines?' })).toHaveTextContent(
      'and so are 2 pins and 1 area on it',
    )
  })
})
