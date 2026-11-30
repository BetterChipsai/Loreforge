import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { MapHidden, MapView } from '@/api/maps'
import type { User } from '@/api/users'
import { ALL_PLAYERS, DM_ONLY, playersAudience } from '@/lib/audience'

import { area, dmMap, layer, pin } from './fixtures'
import { StillHiddenPanel } from './StillHiddenPanel'

const api = vi.hoisted(() => ({
  updateMap: vi.fn(),
  updateLayer: vi.fn(),
  updatePinGroup: vi.fn(),
  updatePin: vi.fn(),
  updateArea: vi.fn(),
}))
vi.mock('@/api/maps', async (original) => ({ ...(await original<typeof import('@/api/maps')>()), ...api }))

const mira = { id: 'mira', displayName: 'Mira', role: 'player', active: true } as User
vi.mock('@/api/users', () => ({
  usePlayers: () => ({ players: [mira], names: new Map([['mira', 'Mira']]) }),
}))

function hidden(kind: MapHidden['kind'], id: string, fields: Partial<MapHidden> = {}): MapHidden {
  return { kind, id, audience: DM_ONLY, effectiveAudience: DM_ONLY, ...fields }
}

function renderPanel(map: MapView) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  const onChanged = vi.fn()
  const onSelectPin = vi.fn()
  const onSelectArea = vi.fn()
  render(
    <QueryClientProvider client={client}>
      <StillHiddenPanel
        map={map}
        onChanged={onChanged}
        onSelectPin={onSelectPin}
        onSelectArea={onSelectArea}
      />
    </QueryClientProvider>,
  )
  return { onChanged, onSelectPin, onSelectArea }
}

describe('StillHiddenPanel', () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset()
  })

  it('says when everything is visible to all players', () => {
    renderPanel(dmMap({}, { stillHidden: [] }))
    expect(screen.getByText('Everything on this map is visible to all players.')).toBeInTheDocument()
  })

  it('lists hidden parts by kind with who can see them', () => {
    renderPanel(
      dmMap(
        { layers: [layer('l1', 'floor', 'Mines')], pins: [pin('p1', 'Old tower')] },
        {
          stillHidden: [
            hidden('pin', 'p1', { label: 'Old tower', audience: playersAudience(['mira']) }),
            hidden('layer', 'l1', { label: 'Mines' }),
            hidden('map', 'm1'),
            hidden('secretBlock', 's1', { label: 'The heir', excerpt: 'The innkeeper is…' }),
          ],
        },
      ),
    )
    const headings = screen.getAllByRole('heading', { level: 3 }).map((heading) => heading.textContent)
    expect(headings).toEqual(['The map', 'Floors and overlays', 'Pins', 'Secret blocks in the description'])
    const pinSection = screen.getByRole('region', { name: 'Pins' })
    expect(within(pinSection).getByText('Old tower')).toBeInTheDocument()
    expect(within(pinSection).getByText('Visible to Mira')).toBeInTheDocument()
    const secrets = screen.getByRole('region', { name: 'Secret blocks in the description' })
    expect(within(secrets).getByText('The innkeeper is…')).toBeInTheDocument()
    expect(within(secrets).getByText(/under Map settings/)).toBeInTheDocument()
    expect(within(secrets).queryByRole('button', { name: 'Reveal to all players' })).toBeNull()
  })

  it('reveals a layer to all players in one click and hands on the reply', async () => {
    const reply = dmMap({ title: 'After' })
    api.updateLayer.mockResolvedValue(reply)
    const { onChanged } = renderPanel(dmMap({}, { stillHidden: [hidden('layer', 'l1', { label: 'Mines' })] }))
    await userEvent.click(screen.getByRole('button', { name: 'Reveal to all players' }))
    await waitFor(() => expect(onChanged).toHaveBeenCalledWith(reply))
    expect(api.updateLayer).toHaveBeenCalledWith('l1', { audience: ALL_PLAYERS })
  })

  it('reveals the map itself through the map', async () => {
    api.updateMap.mockResolvedValue(dmMap())
    renderPanel(dmMap({}, { stillHidden: [hidden('map', 'm1')] }))
    expect(screen.getByText('This map: Map of the Vale')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Reveal to all players' }))
    await waitFor(() => expect(api.updateMap).toHaveBeenCalledWith('m1', { audience: ALL_PLAYERS }))
  })

  it('reveals a pin to chosen players', async () => {
    api.updatePin.mockResolvedValue(dmMap())
    renderPanel(dmMap({}, { stillHidden: [hidden('pin', 'p1', { label: 'Old tower' })] }))
    await userEvent.click(screen.getByRole('button', { name: 'Reveal to…' }))
    await userEvent.click(screen.getByRole('radio', { name: 'Specific players' }))
    await userEvent.click(screen.getByRole('checkbox', { name: 'Mira' }))
    await userEvent.click(screen.getByRole('button', { name: 'Save audience' }))
    await waitFor(() =>
      expect(api.updatePin).toHaveBeenCalledWith('p1', { audience: playersAudience(['mira']) }),
    )
  })

  it('lists areas after pins and reveals one through the area', async () => {
    const reply = dmMap({ title: 'After' })
    api.updateArea.mockResolvedValue(reply)
    const { onChanged } = renderPanel(
      dmMap(
        { areas: [area('a1', 'Witchwood')] },
        { stillHidden: [hidden('area', 'a1'), hidden('pin', 'p1', { label: 'Old tower' })] },
      ),
    )
    const headings = screen.getAllByRole('heading', { level: 3 }).map((heading) => heading.textContent)
    expect(headings).toEqual(['Pins', 'Areas'])
    const areas = screen.getByRole('region', { name: 'Areas' })
    // Without a label of its own, the item is named after the area.
    expect(within(areas).getByText('Witchwood')).toBeInTheDocument()
    await userEvent.click(within(areas).getByRole('button', { name: 'Reveal to all players' }))
    await waitFor(() => expect(onChanged).toHaveBeenCalledWith(reply))
    expect(api.updateArea).toHaveBeenCalledWith('a1', { audience: ALL_PLAYERS })
    expect(api.updatePin).not.toHaveBeenCalled()
  })

  it('explains an area only its containers hide instead of offering a reveal', () => {
    renderPanel(
      dmMap({}, { stillHidden: [hidden('area', 'a2', { label: 'Stag meadows', audience: ALL_PLAYERS })] }),
    )
    const areas = screen.getByRole('region', { name: 'Areas' })
    expect(
      within(areas).getByText(/its group, its floor, the map or the universe still narrows/),
    ).toBeInTheDocument()
    expect(within(areas).queryByRole('button', { name: 'Reveal to all players' })).toBeNull()
  })

  it('selects a pin on the map', async () => {
    const { onSelectPin } = renderPanel(
      dmMap({}, { stillHidden: [hidden('pin', 'p1', { label: 'Old tower' })] }),
    )
    await userEvent.click(screen.getByRole('button', { name: 'Show on the map: Old tower' }))
    expect(onSelectPin).toHaveBeenCalledWith('p1')
  })

  it('selects an area on the map', async () => {
    const { onSelectArea, onSelectPin } = renderPanel(
      dmMap({ areas: [area('a1', 'Witchwood')] }, { stillHidden: [hidden('area', 'a1')] }),
    )
    const areas = screen.getByRole('region', { name: 'Areas' })
    await userEvent.click(within(areas).getByRole('button', { name: 'Show on the map: Witchwood' }))
    expect(onSelectArea).toHaveBeenCalledExactlyOnceWith('a1')
    expect(onSelectPin).not.toHaveBeenCalled()
  })

  it('explains a part only its container hides instead of offering a reveal', () => {
    renderPanel(
      dmMap({}, { stillHidden: [hidden('group', 'g1', { label: 'Rumours', audience: ALL_PLAYERS })] }),
    )
    expect(screen.getByText(/the map or the universe still narrows/)).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Reveal to all players' })).toBeNull()
  })

  it('shows a failed reveal where it happened', async () => {
    const { ApiRequestError } = await import('@/api/client')
    api.updatePinGroup.mockRejectedValue(new ApiRequestError(422, 'unknown_player', 'no'))
    renderPanel(dmMap({}, { stillHidden: [hidden('group', 'g1', { label: 'Rumours' })] }))
    await userEvent.click(screen.getByRole('button', { name: 'Reveal to all players' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('isn’t a player')
  })
})
