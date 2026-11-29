import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { Audience } from '@/api/content'
import { ApiRequestError } from '@/api/client'
import type { AreaView, PinView } from '@/api/maps'

import { BulkPanel } from './BulkPanel'
import { ALL, dmScope, players, testArea, testGroup, testMap, testPin } from './testing'
import { useMapWrites } from './writes'

const updatePins = vi.hoisted(() => vi.fn())
const updateAreas = vi.hoisted(() => vi.fn())
vi.mock('@/api/maps', async (original) => ({
  ...(await original<typeof import('@/api/maps')>()),
  updatePins,
  updateAreas,
}))

const mira: Audience = { kind: 'players', players: ['mira'] }
const map = testMap({ groups: [testGroup('towns', { name: 'Towns' })] })

function Harness({ pins, areas, onClear }: { pins: PinView[]; areas: AreaView[]; onClear: () => void }) {
  const { write, state } = useMapWrites(dmScope)
  return (
    <>
      <p data-testid="status">
        {state.kind === 'saved' ? state.message : state.kind === 'error' ? state.message : state.kind}
      </p>
      <BulkPanel map={map} pins={pins} areas={areas} players={players} write={write} onClear={onClear} />
    </>
  )
}

function renderPanel(pins: PinView[], areas: AreaView[] = []) {
  const onClear = vi.fn()
  const client = new QueryClient()
  render(
    <QueryClientProvider client={client}>
      <Harness pins={pins} areas={areas} onClear={onClear} />
    </QueryClientProvider>,
  )
  return onClear
}

describe('BulkPanel', () => {
  beforeEach(() => {
    updatePins.mockReset()
    updatePins.mockResolvedValue(map)
    updateAreas.mockReset()
    updateAreas.mockResolvedValue(map)
  })

  it('moves every selected pin into a group, or out of all groups', async () => {
    const user = userEvent.setup()
    renderPanel([testPin('a'), testPin('b')])
    expect(screen.getByRole('heading', { name: '2 pins selected' })).toBeInTheDocument()

    await user.selectOptions(screen.getByRole('combobox', { name: 'Move to group' }), 'Towns')
    await user.click(screen.getByRole('button', { name: 'Move' }))
    expect(updatePins).toHaveBeenCalledWith('map', { pinIds: ['a', 'b'], groupId: 'towns' })
    await waitFor(() => expect(screen.getByTestId('status')).toHaveTextContent('Moved 2 pins.'))

    await user.selectOptions(screen.getByRole('combobox', { name: 'Move to group' }), 'No group')
    await user.click(screen.getByRole('button', { name: 'Move' }))
    expect(updatePins).toHaveBeenLastCalledWith('map', { pinIds: ['a', 'b'], groupId: null })
  })

  it('reveals every selected pin to all players in one click', async () => {
    const user = userEvent.setup()
    renderPanel([testPin('a'), testPin('b', {}, mira)])
    await user.click(screen.getByRole('button', { name: 'Reveal to all players' }))
    expect(updatePins).toHaveBeenCalledWith('map', { pinIds: ['a', 'b'], audience: ALL })
    await waitFor(() => expect(screen.getByTestId('status')).toHaveTextContent('Changed who can see 2 pins.'))
  })

  it('reveals them to chosen players', async () => {
    const user = userEvent.setup()
    renderPanel([testPin('a')])
    expect(screen.getByRole('heading', { name: '1 pin selected' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Reveal to…' }))
    const choice = await screen.findByRole('group', { name: 'Who can see these pins' })
    await user.click(within(choice).getByRole('radio', { name: 'Specific players' }))
    await user.click(within(choice).getByRole('checkbox', { name: 'Mira' }))
    await user.click(screen.getByRole('button', { name: 'Save audience' }))
    expect(updatePins).toHaveBeenCalledWith('map', { pinIds: ['a'], audience: mira })
  })

  it('starts “Reveal to…” from the audience the pins share', async () => {
    const user = userEvent.setup()
    renderPanel([testPin('a', {}, mira), testPin('b', {}, mira)])
    await user.click(screen.getByRole('button', { name: 'Reveal to…' }))
    const choice = await screen.findByRole('group', { name: 'Who can see these pins' })
    expect(within(choice).getByRole('checkbox', { name: 'Mira' })).toBeChecked()
  })

  it('clears the selection', async () => {
    const user = userEvent.setup()
    const onClear = renderPanel([testPin('a'), testPin('b')])
    await user.click(screen.getByRole('button', { name: 'Clear selection' }))
    expect(onClear).toHaveBeenCalled()
  })

  it('changes selected areas alone with one request, and says so', async () => {
    const user = userEvent.setup()
    renderPanel([], [testArea('vale'), testArea('wood')])
    expect(screen.getByRole('heading', { name: '2 areas selected' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Reveal to all players' }))
    expect(updateAreas).toHaveBeenCalledExactlyOnceWith('map', { areaIds: ['vale', 'wood'], audience: ALL })
    expect(updatePins).not.toHaveBeenCalled()
    await waitFor(() =>
      expect(screen.getByTestId('status')).toHaveTextContent('Changed who can see 2 areas.'),
    )
    await user.click(screen.getByRole('button', { name: 'Move' }))
    await waitFor(() => expect(screen.getByTestId('status')).toHaveTextContent('Moved 2 areas.'))
  })

  it('changes the pins first, then the areas, of a mixed selection', async () => {
    const user = userEvent.setup()
    let answer: (view: typeof map) => void = () => undefined
    updatePins.mockReturnValue(new Promise((resolve) => (answer = resolve)))
    renderPanel([testPin('a'), testPin('b')], [testArea('vale')])
    expect(screen.getByRole('heading', { name: '2 pins and 1 area selected' })).toBeInTheDocument()
    await user.selectOptions(screen.getByRole('combobox', { name: 'Move to group' }), 'Towns')
    await user.click(screen.getByRole('button', { name: 'Move' }))
    expect(updatePins).toHaveBeenCalledWith('map', { pinIds: ['a', 'b'], groupId: 'towns' })
    // The areas wait for the pins' answer.
    expect(updateAreas).not.toHaveBeenCalled()
    answer(map)
    await waitFor(() =>
      expect(updateAreas).toHaveBeenCalledWith('map', { areaIds: ['vale'], groupId: 'towns' }),
    )
    await waitFor(() => expect(screen.getByTestId('status')).toHaveTextContent('Moved 2 pins and 1 area.'))
  })

  it('says who can see what is selected, from the audience pins and areas share', async () => {
    const user = userEvent.setup()
    renderPanel([testPin('a', {}, mira)], [testArea('vale', {}, mira)])
    await user.click(screen.getByRole('button', { name: 'Reveal to…' }))
    const choice = await screen.findByRole('group', { name: 'Who can see what’s selected' })
    expect(within(choice).getByRole('checkbox', { name: 'Mira' })).toBeChecked()
  })

  it('leaves the areas alone when the pins’ change is refused', async () => {
    const user = userEvent.setup()
    updatePins.mockRejectedValue(new ApiRequestError(0, 'network', 'down'))
    renderPanel([testPin('a')], [testArea('vale')])
    await user.click(screen.getByRole('button', { name: 'Reveal to all players' }))
    await waitFor(() =>
      expect(screen.getByTestId('status')).toHaveTextContent('The server could not be reached'),
    )
    expect(updateAreas).not.toHaveBeenCalled()
  })

  it('says when the pins changed but the areas didn’t', async () => {
    const user = userEvent.setup()
    updateAreas.mockRejectedValue(new ApiRequestError(0, 'network', 'down'))
    renderPanel([testPin('a')], [testArea('vale')])
    await user.click(screen.getByRole('button', { name: 'Reveal to all players' }))
    expect(await screen.findByRole('alert')).toHaveTextContent(
      /^Changed the pins, but not the areas\. The server could not be reached/,
    )
    expect(updatePins).toHaveBeenCalledTimes(1)
  })
})
