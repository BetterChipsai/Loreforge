import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { MapView } from '@/api/maps'
import { ALL_PLAYERS, DM_ONLY } from '@/lib/audience'

import { area, dmMap, group, pin } from './fixtures'
import { GroupsPanel } from './GroupsPanel'

const api = vi.hoisted(() => ({
  createPinGroup: vi.fn(),
  updatePinGroup: vi.fn(),
  deletePinGroup: vi.fn(),
  orderPinGroups: vi.fn(),
}))
vi.mock('@/api/maps', async (original) => ({ ...(await original<typeof import('@/api/maps')>()), ...api }))
vi.mock('@/api/users', () => ({ usePlayers: () => ({ players: [], names: new Map() }) }))

function renderPanel(map: MapView) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  const onChanged = vi.fn()
  render(
    <QueryClientProvider client={client}>
      <GroupsPanel map={map} onChanged={onChanged} />
    </QueryClientProvider>,
  )
  return { onChanged }
}

const towns = group('g1', 'Towns', { color: 'wax', icon: 'castle' })
const rumours = group('g2', 'Rumours')

describe('GroupsPanel', () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset()
  })

  it('invites the first group when there is none', () => {
    renderPanel(dmMap())
    expect(screen.getByText(/No groups yet/)).toBeInTheDocument()
  })

  it('adds a DM-only group with its colour and icon', async () => {
    const reply = dmMap({ groups: [towns] })
    api.createPinGroup.mockResolvedValue({ id: 'g1', map: reply })
    const { onChanged } = renderPanel(dmMap())
    const form = screen.getByRole('form', { name: 'Add a group' })
    await userEvent.type(within(form).getByRole('textbox', { name: 'Name' }), 'Towns')
    await userEvent.click(within(form).getByRole('radio', { name: 'Sea blue' }))
    await userEvent.click(within(form).getByRole('button', { name: 'Icon: Pin' }))
    await userEvent.click(screen.getByRole('radio', { name: 'Castle' }))
    await userEvent.keyboard('{Escape}')
    await userEvent.click(within(form).getByRole('button', { name: 'Add group' }))
    await waitFor(() => expect(onChanged).toHaveBeenCalledWith(reply))
    expect(api.createPinGroup).toHaveBeenCalledWith('m1', {
      name: 'Towns',
      color: 'sea',
      icon: 'castle',
      audience: DM_ONLY,
    })
    expect(within(form).getByRole('status')).toHaveTextContent('Added Towns.')
  })

  it('asks for a name before adding', async () => {
    renderPanel(dmMap())
    const form = screen.getByRole('form', { name: 'Add a group' })
    await userEvent.click(within(form).getByRole('button', { name: 'Add group' }))
    expect(within(form).getByText('Give the group a name.')).toBeInTheDocument()
    expect(within(form).getByRole('textbox', { name: 'Name' })).toHaveFocus()
    expect(api.createPinGroup).not.toHaveBeenCalled()
  })

  it('renames a group when the field is left', async () => {
    api.updatePinGroup.mockResolvedValue(dmMap({ groups: [{ ...towns, name: 'Cities' }] }))
    renderPanel(dmMap({ groups: [towns] }))
    const name = screen.getByRole('textbox', { name: 'Name of Towns' })
    await userEvent.clear(name)
    await userEvent.type(name, 'Cities')
    await userEvent.tab()
    await waitFor(() => expect(api.updatePinGroup).toHaveBeenCalledWith('g1', { name: 'Cities' }))
  })

  it('changes the colour, shown at once and saved after a pause', async () => {
    api.updatePinGroup.mockResolvedValue(dmMap({ groups: [{ ...towns, color: 'moss' }] }))
    renderPanel(dmMap({ groups: [towns] }))
    const colours = screen.getByRole('group', { name: 'Colour of Towns' })
    await userEvent.click(within(colours).getByRole('radio', { name: 'Moss' }))
    expect(within(colours).getByRole('radio', { name: 'Moss' })).toBeChecked()
    await waitFor(() => expect(api.updatePinGroup).toHaveBeenCalledWith('g1', { color: 'moss' }))
    expect(api.updatePinGroup).toHaveBeenCalledTimes(1)
  })

  it('switches whether the group is on when the map opens', async () => {
    api.updatePinGroup.mockResolvedValue(dmMap({ groups: [{ ...towns, defaultOn: false }] }))
    renderPanel(dmMap({ groups: [towns] }))
    await userEvent.click(screen.getByRole('checkbox', { name: 'Show when the map opens' }))
    await waitFor(() => expect(api.updatePinGroup).toHaveBeenCalledWith('g1', { defaultOn: false }))
  })

  it('reveals a group to all players', async () => {
    api.updatePinGroup.mockResolvedValue(dmMap())
    renderPanel(dmMap({ groups: [towns] }))
    expect(screen.getByText('Visible to DM only')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Reveal to all players' }))
    await waitFor(() => expect(api.updatePinGroup).toHaveBeenCalledWith('g1', { audience: ALL_PLAYERS }))
  })

  it('moves a group down', async () => {
    api.orderPinGroups.mockResolvedValue(dmMap({ groups: [rumours, towns] }))
    renderPanel(dmMap({ groups: [towns, rumours] }))
    await userEvent.click(screen.getByRole('button', { name: 'Move Towns down' }))
    await waitFor(() => expect(api.orderPinGroups).toHaveBeenCalledWith('m1', ['g2', 'g1']))
    // The first can't go further up.
    await userEvent.click(screen.getByRole('button', { name: 'Move Towns up' }))
    expect(api.orderPinGroups).toHaveBeenCalledTimes(1)
  })

  it('moves a group twice when Move is pressed twice before the first reply', async () => {
    const ruins = group('g3', 'Ruins')
    const replies: ((view: MapView) => void)[] = []
    api.orderPinGroups.mockImplementation(() => new Promise<MapView>((resolve) => replies.push(resolve)))
    renderPanel(dmMap({ groups: [towns, rumours, ruins] }))
    const down = screen.getByRole('button', { name: 'Move Towns down' })
    await userEvent.click(down)
    await userEvent.click(down)
    await waitFor(() => expect(api.orderPinGroups).toHaveBeenCalledTimes(1))
    expect(api.orderPinGroups).toHaveBeenLastCalledWith('m1', ['g2', 'g1', 'g3'])
    replies[0]?.(dmMap({ groups: [rumours, towns, ruins] }))
    // The second move starts from where the first left Towns.
    await waitFor(() => expect(api.orderPinGroups).toHaveBeenCalledTimes(2))
    expect(api.orderPinGroups).toHaveBeenLastCalledWith('m1', ['g2', 'g3', 'g1'])
    replies[1]?.(dmMap({ groups: [rumours, ruins, towns] }))
  })

  it('deletes a group after saying its pins stay', async () => {
    const reply = dmMap({ groups: [] })
    api.deletePinGroup.mockResolvedValue(reply)
    const { onChanged } = renderPanel(
      dmMap({ groups: [towns], pins: [pin('p1', 'Emberfall', { groupId: 'g1' })] }),
    )
    expect(screen.getByText('1 pin')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Delete Towns' }))
    const dialog = screen.getByRole('dialog', { name: 'Delete Towns?' })
    expect(dialog).toHaveTextContent('keeps exactly who can see it now')
    await userEvent.click(within(dialog).getByRole('button', { name: 'Delete Towns' }))
    await waitFor(() => expect(onChanged).toHaveBeenCalledWith(reply))
    expect(api.deletePinGroup).toHaveBeenCalledWith('g1')
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  })

  it('counts a group’s pins and areas, and keeps them when it is deleted', async () => {
    renderPanel(
      dmMap({
        groups: [towns, rumours],
        pins: [pin('p1', 'Emberfall', { groupId: 'g1' }), pin('p2', 'Hollow', { groupId: 'g1' })],
        areas: [area('a1', 'Witchwood', { groupId: 'g1' }), area('a2', 'Marsh', { groupId: 'g2' })],
      }),
    )
    expect(screen.getByRole('heading', { name: 'Groups' })).toBeInTheDocument()
    expect(screen.getByText('2 pins and 1 area')).toBeInTheDocument()
    expect(screen.getByText('1 area')).toBeInTheDocument()
    await userEvent.click(screen.getByRole('button', { name: 'Delete Towns' }))
    expect(screen.getByRole('dialog', { name: 'Delete Towns?' })).toHaveTextContent(
      'Its pins and areas stay on the map without a group',
    )
  })
})
