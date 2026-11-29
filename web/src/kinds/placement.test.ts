import { describe, expect, it } from 'vitest'

import type { PageView } from '@/api/content'

import { mapTargets, type Placement, placementHref, placementSearch, placementsOf } from './placement'

type Derived = NonNullable<PageView['derived']>
type PinRow = NonNullable<Derived['pins']>[number]
type AreaRow = NonNullable<Derived['areas']>[number]

function pin(mapId: string, mapTitle: string, pinId: string, label: string): PinRow {
  return { map: { id: mapId, title: mapTitle }, pinId, label }
}

function area(mapId: string, mapTitle: string, areaId: string, label: string): AreaRow {
  return { map: { id: mapId, title: mapTitle }, areaId, label }
}

/** `kind:id` of each placement, in order. */
function keys(placements: Placement[]): string[] {
  return placements.map((p) => `${p.kind}:${p.id}`)
}

describe('placementsOf ("On maps", SPEC §8)', () => {
  it('has nothing without derived lists, pins or areas', () => {
    expect(placementsOf(undefined)).toEqual([])
    expect(placementsOf({})).toEqual([])
    expect(placementsOf({ pins: [], areas: [] })).toEqual([])
  })

  it('turns pins and areas into placements of their kind', () => {
    expect(
      placementsOf({
        pins: [pin('m1', 'The Vale', 'p1', 'Ravenhold')],
        areas: [area('m2', 'Trade roads', 'a1', 'Emberreach')],
      }),
    ).toEqual([
      { kind: 'pin', id: 'p1', label: 'Ravenhold', map: { id: 'm1', title: 'The Vale' } },
      { kind: 'area', id: 'a1', label: 'Emberreach', map: { id: 'm2', title: 'Trade roads' } },
    ])
  })

  it('merges pins and areas by map title, then label, ignoring case', () => {
    const placements = placementsOf({
      // Each list in the server's order, as it arrives.
      pins: [pin('m1', 'the Vale', 'p1', 'Keep'), pin('m2', 'Trade roads', 'p2', 'bridge')],
      areas: [area('m1', 'the Vale', 'a1', 'Forest'), area('m2', 'Trade roads', 'a2', 'Arden')],
    })
    // "the vale" < "trade roads" once lower-cased, though "T" < "t" as written.
    expect(keys(placements)).toEqual(['area:a1', 'pin:p1', 'area:a2', 'pin:p2'])
  })

  it('keeps the rows of two maps with the same title together, by map id', () => {
    const placements = placementsOf({
      pins: [pin('m1', 'Vale', 'p1', 'B'), pin('m2', 'Vale', 'p2', 'A')],
      areas: [area('m1', 'Vale', 'a1', 'C'), area('m2', 'Vale', 'a2', 'D')],
    })
    expect(keys(placements)).toEqual(['pin:p1', 'area:a1', 'pin:p2', 'area:a2'])
  })

  it('puts an area before a pin with the same label, then orders by id', () => {
    const placements = placementsOf({
      pins: [pin('m1', 'Vale', 'p2', 'Keep'), pin('m1', 'Vale', 'p1', 'keep')],
      areas: [area('m1', 'Vale', 'a2', 'KEEP'), area('m1', 'Vale', 'a1', 'Keep')],
    })
    expect(keys(placements)).toEqual(['area:a1', 'area:a2', 'pin:p1', 'pin:p2'])
  })

  it("compares characters, not the browser's collation", () => {
    const placements = placementsOf({
      pins: [pin('m1', 'Vale', 'p1', 'Zeta')],
      areas: [area('m1', 'Vale', 'a1', 'Ápex')],
    })
    // "z" (U+007A) comes before "á" (U+00E1); `localeCompare` would put "Ápex" first.
    expect(keys(placements)).toEqual(['pin:p1', 'area:a1'])
  })

  it('orders characters beyond U+FFFF by code point, as the server does', () => {
    const placements = placementsOf({
      pins: [pin('m1', 'Vale', 'p1', '\u{1F5FA} Atlas')],
      areas: [area('m1', 'Vale', 'a1', '� Atlas')],
    })
    // U+FFFD < U+1F5FA, though the emoji's first UTF-16 unit (U+D83D) is smaller.
    expect(keys(placements)).toEqual(['area:a1', 'pin:p1'])
  })
})

describe('placement links (ADR-135)', () => {
  const onPin: Placement = { kind: 'pin', id: 'p1', label: 'Keep', map: { id: 'm1', title: 'Vale' } }
  const onArea: Placement = { kind: 'area', id: 'a1', label: 'Forest', map: { id: 'm2', title: 'Roads' } }

  it('searches for the pin or the area', () => {
    expect(placementSearch(onPin)).toStrictEqual({ pin: 'p1' })
    expect(placementSearch(onArea)).toStrictEqual({ area: 'a1' })
  })

  it("opens the placement's map on it", () => {
    expect(placementHref(onPin)).toStrictEqual({
      to: '/maps/$mapId',
      params: { mapId: 'm1' },
      search: { pin: 'p1' },
    })
    expect(placementHref(onArea)).toStrictEqual({
      to: '/maps/$mapId',
      params: { mapId: 'm2' },
      search: { area: 'a1' },
    })
  })

  it('carries the map a drill-down came from', () => {
    expect(placementHref(onArea, 'm0')).toStrictEqual({
      to: '/maps/$mapId',
      params: { mapId: 'm2' },
      search: { area: 'a1', from: 'm0' },
    })
  })
})

describe('mapTargets (map fields, ADR-136)', () => {
  it('has none without pins or areas', () => {
    expect(mapTargets(undefined).size).toBe(0)
    expect(mapTargets({ maps: [{ id: 'm1', title: 'Vale' }] }).size).toBe(0)
  })

  it('opens each map on the first pin there, or on its first area if it has one', () => {
    const targets = mapTargets({
      pins: [
        pin('m1', 'Vale', 'p2', 'Keep'),
        pin('m1', 'Vale', 'p1', 'Bridge'),
        pin('m2', 'Roads', 'p3', 'Inn'),
      ],
      areas: [area('m2', 'Roads', 'a2', 'Woods'), area('m2', 'Roads', 'a1', 'Fields')],
    })
    expect(Object.fromEntries(targets)).toStrictEqual({ m1: { pin: 'p1' }, m2: { area: 'a1' } })
  })

  it('leaves a map that depicts the page as it is', () => {
    const targets = mapTargets({
      maps: [{ id: 'm1', title: 'Vale' }],
      pins: [pin('m1', 'Vale', 'p1', 'Keep'), pin('m2', 'Roads', 'p2', 'Keep')],
      areas: [area('m1', 'Vale', 'a1', 'Keep')],
    })
    expect([...targets]).toEqual([['m2', { pin: 'p2' }]])
  })
})
