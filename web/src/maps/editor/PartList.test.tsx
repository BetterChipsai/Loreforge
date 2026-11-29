import '@/i18n'

import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { createRef } from 'react'
import { describe, expect, it, vi } from 'vitest'

import type { AreaView, PinView } from '@/api/maps'
import { placeKey } from '@/maps/places'

import { PartList } from './PartList'
import { EMPTY_SELECTION, type PlaceSelection, selectAll } from './selection'
import { ALL, testArea, testGroup, testPin } from './testing'

const pins = [
  testPin('a', { label: 'Old tower' }, ALL),
  testPin('b', { label: 'Emberfall', groupId: 'towns' }),
]
const areas = [
  testArea('w', { label: 'Witchwood', shape: { kind: 'circle', x: 500, y: 500, radius: 40 } }),
  testArea('e', { label: 'Emberreach', groupId: 'towns' }, ALL),
]

function renderList(
  parts: { pins?: PinView[]; areas?: AreaView[] } = {},
  selection: PlaceSelection = EMPTY_SELECTION,
) {
  const callbacks = { onOpen: vi.fn(), onCheck: vi.fn(), onSelectAll: vi.fn() }
  render(
    <PartList
      pins={parts.pins ?? pins}
      areas={parts.areas ?? areas}
      groups={[testGroup('towns', { name: 'Towns' })]}
      floorName="Base map"
      selection={selection}
      headingRef={createRef()}
      {...callbacks}
    />,
  )
  return callbacks
}

function namesIn(region: string): string[] {
  return within(screen.getByRole('region', { name: region }))
    .getAllByRole('checkbox')
    .map((box) => box.getAttribute('aria-label') ?? '')
}

describe('PartList', () => {
  it('lists the pins and the areas apart, each by label, with their group and seal', () => {
    renderList()
    expect(screen.getByRole('heading', { level: 2, name: 'Pins and areas on Base map' })).toBeInTheDocument()
    expect(namesIn('Pins')).toEqual(['Select Emberfall', 'Select Old tower'])
    expect(namesIn('Areas')).toEqual(['Select Emberreach', 'Select Witchwood'])
    const areasList = screen.getByRole('region', { name: 'Areas' })
    expect(within(areasList).getByText('Towns')).toBeInTheDocument()
    expect(within(areasList).getAllByText('Not every player can see this area')).toHaveLength(1)
    expect(screen.getAllByText('Not every player can see this pin')).toHaveLength(1)
  })

  it('finds pins and areas by one name', async () => {
    const user = userEvent.setup()
    renderList()
    await user.type(screen.getByRole('searchbox', { name: 'Find a pin or area' }), 'ember')
    expect(namesIn('Pins')).toEqual(['Select Emberfall'])
    expect(namesIn('Areas')).toEqual(['Select Emberreach'])
    await user.clear(screen.getByRole('searchbox', { name: 'Find a pin or area' }))
    await user.type(screen.getByRole('searchbox', { name: 'Find a pin or area' }), 'wood')
    // A section with nothing in it isn't shown.
    expect(screen.queryByRole('region', { name: 'Pins' })).not.toBeInTheDocument()
    expect(namesIn('Areas')).toEqual(['Select Witchwood'])
    await user.type(screen.getByRole('searchbox', { name: 'Find a pin or area' }), 'x')
    expect(screen.getByText('Nothing here is called “woodx”.')).toBeInTheDocument()
  })

  it('says when the floor has nothing yet', () => {
    renderList({ pins: [], areas: [] })
    expect(
      screen.getByText(
        'Nothing here yet. Click the map to add a pin, or choose a shape tool to draw an area.',
      ),
    ).toBeInTheDocument()
    expect(screen.queryByRole('searchbox')).not.toBeInTheDocument()
  })

  it('lists areas on a floor without pins', () => {
    renderList({ pins: [] })
    expect(screen.queryByRole('region', { name: 'Pins' })).not.toBeInTheDocument()
    expect(namesIn('Areas')).toHaveLength(2)
  })

  it('opens and checks pins and areas by their keys', async () => {
    const user = userEvent.setup()
    const { onOpen, onCheck } = renderList()
    await user.click(screen.getByRole('button', { name: 'Witchwood' }))
    expect(onOpen).toHaveBeenCalledWith({ kind: 'area', area: areas[0] })
    await user.click(screen.getByRole('button', { name: 'Old tower' }))
    expect(onOpen).toHaveBeenLastCalledWith({ kind: 'pin', pin: pins[0] })
    await user.click(screen.getByRole('checkbox', { name: 'Select Emberreach' }))
    expect(onCheck).toHaveBeenCalledWith(placeKey('area', 'e'), true)
    await user.click(screen.getByRole('checkbox', { name: 'Select Emberfall' }))
    expect(onCheck).toHaveBeenLastCalledWith(placeKey('pin', 'b'), true)
  })

  it('selects every pin and area shown, then none', async () => {
    const user = userEvent.setup()
    const { onSelectAll } = renderList()
    await user.type(screen.getByRole('searchbox', { name: 'Find a pin or area' }), 'ember')
    await user.click(screen.getByRole('button', { name: 'Select all' }))
    expect(onSelectAll).toHaveBeenCalledWith([placeKey('pin', 'b'), placeKey('area', 'e')])
  })

  it('offers “Select none” once everything shown is selected', async () => {
    const user = userEvent.setup()
    const all = selectAll([
      placeKey('pin', 'a'),
      placeKey('pin', 'b'),
      placeKey('area', 'w'),
      placeKey('area', 'e'),
    ])
    const { onSelectAll } = renderList({}, all)
    expect(screen.getByRole('checkbox', { name: 'Select Witchwood' })).toBeChecked()
    await user.click(screen.getByRole('button', { name: 'Select none' }))
    expect(onSelectAll).toHaveBeenCalledWith([])
  })
})
