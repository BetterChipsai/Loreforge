import { describe, expect, it } from 'vitest'

import { area, keep, keepAreas, layer, pin } from './fixtures'
import {
  activeFloor,
  floorsOf,
  hasLegend,
  initialLegend,
  overlaysOf,
  showingPart,
  toggled,
  visibleParts,
} from './legend'

const ids = (pins: { id: string }[]) => pins.map((item) => item.id)

describe('the legend when a map opens', () => {
  it('opens on the first floor that is on by default, with the default overlays and groups on', () => {
    const legend = initialLegend(keep())
    expect(legend.floorId).toBe('cellar')
    // "Fog" is on by default but has no image yet, so it can't be shown.
    expect([...legend.overlayIds]).toEqual(['borders'])
    expect([...legend.groupIds]).toEqual(['towns'])
  })

  it('opens on the base image when no floor with an image is on by default', () => {
    const map = keep({
      layers: [
        layer({ id: 'cellar', kind: 'floor', name: 'Cellar' }),
        layer({ id: 'attic', kind: 'floor', name: 'Attic', defaultOn: true, image: null }),
      ],
    })
    expect(initialLegend(map).floorId).toBeNull()
    expect(initialLegend(keep({ layers: [] })).floorId).toBeNull()
  })

  it('splits layers into floors and overlays, in order', () => {
    expect(ids(floorsOf(keep()))).toEqual(['cellar', 'attic'])
    expect(ids(overlaysOf(keep()))).toEqual(['borders', 'roads', 'fog'])
    expect(floorsOf({})).toEqual([])
  })

  it('has a legend only with layers, groups, a description or a scale', () => {
    const bare = keep({ layers: [], groups: [], description: null, scale: null })
    expect(hasLegend(bare)).toBe(false)
    expect(hasLegend({ ...bare, scale: { distance: 2, unit: 'miles' } })).toBe(true)
    expect(hasLegend({ ...bare, description: { type: 'doc', content: [] } })).toBe(false)
    expect(hasLegend({ ...bare, description: { type: 'doc', content: [{ type: 'paragraph' }] } })).toBe(true)
    expect(hasLegend(keep())).toBe(true)
  })
})

describe('which pins and areas show', () => {
  const map = keep()
  const groups = new Map((map.groups ?? []).map((group) => [group.id, group]))
  const pins = map.pins ?? []

  it('shows the pins of the chosen floor whose group is on, and ungrouped pins', () => {
    expect(ids(visibleParts(pins, 'cellar', new Set(['towns']), groups))).toEqual(['crypt', 'cask'])
    expect(ids(visibleParts(pins, 'cellar', new Set(['towns', 'rumours']), groups))).toEqual([
      'crypt',
      'whisper',
      'cask',
    ])
    expect(ids(visibleParts(pins, 'cellar', new Set(), groups))).toEqual(['cask'])
  })

  it('shows the base image’s pins when no floor is chosen', () => {
    expect(ids(visibleParts(pins, null, new Set(['towns']), groups))).toEqual(['gate', 'well'])
    expect(ids(visibleParts(pins, null, new Set(), groups))).toEqual(['well'])
  })

  it('shows a pin whose group the legend doesn’t list, since nothing could turn it on', () => {
    const stray = pin({ id: 'stray', label: 'Stray', groupId: 'gone' })
    expect(ids(visibleParts([stray], null, new Set(), groups))).toEqual(['stray'])
  })

  it('shows areas by the same floor and group toggles as pins', () => {
    const areas = keepAreas()
    expect(ids(visibleParts(areas, null, new Set(['towns']), groups))).toEqual(['walls', 'market'])
    // Turning Towns off hides its area along with its pins.
    expect(ids(visibleParts(areas, null, new Set(), groups))).toEqual(['walls'])
    expect(ids(visibleParts(areas, 'cellar', new Set(['towns']), groups))).toEqual([])
    expect(ids(visibleParts(areas, 'cellar', new Set(['rumours']), groups))).toEqual(['haunt'])
    const stray = area({ id: 'stray', label: 'Stray', groupId: 'gone' })
    expect(ids(visibleParts([stray], null, new Set(), groups))).toEqual(['stray'])
  })

  it('falls back to the base image when the chosen floor is gone', () => {
    const legend = initialLegend(keep())
    expect(activeFloor(keep(), legend)).toBe('cellar')
    expect(activeFloor(keep({ layers: [] }), legend)).toBeNull()
  })
})

describe('switching the legend', () => {
  it('toggles one id without touching the original set', () => {
    const on = new Set(['a'])
    expect([...toggled(on, 'b', true)]).toEqual(['a', 'b'])
    expect([...toggled(on, 'a', false)]).toEqual([])
    expect([...on]).toEqual(['a'])
  })

  it('shows a pin by choosing its floor and turning its group on', () => {
    const legend = initialLegend(keep())
    const whisper = keep().pins?.find((item) => item.id === 'whisper')
    const gate = keep().pins?.find((item) => item.id === 'gate')
    if (!whisper || !gate) throw new Error('fixture pins missing')

    const shown = showingPart(legend, whisper)
    expect(shown.floorId).toBe('cellar')
    expect([...shown.groupIds].sort()).toEqual(['rumours', 'towns'])
    expect(shown.overlayIds).toBe(legend.overlayIds)

    expect(showingPart(legend, gate).floorId).toBeNull()
  })

  it('shows an area the same way', () => {
    const legend = initialLegend(keep())
    const haunt = keepAreas().find((item) => item.id === 'haunt')
    if (!haunt) throw new Error('fixture area missing')
    const shown = showingPart({ ...legend, floorId: null }, haunt)
    expect(shown.floorId).toBe('cellar')
    expect([...shown.groupIds].sort()).toEqual(['rumours', 'towns'])
  })
})
