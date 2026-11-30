import { describe, expect, it } from 'vitest'

import type { PageView } from '@/api/content'

import {
  fieldMaps,
  hasMapField,
  mapTargets,
  type Placement,
  placeOnMap,
  placementHref,
  placementSearch,
  placementsOf,
} from './placement'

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

type MapRow = { id: string; title: string }

/**
 * A page as one viewer gets it: `listed` is the maps field (region and site) as projected for that
 * viewer, `maps` the titles of the listed maps they may see, `derived` their own lists.
 */
function viewed(
  listed: string[] | undefined,
  maps: MapRow[],
  derived?: Derived,
  kind: 'region' | 'site' | 'character' = 'region',
): Pick<PageView, 'kind' | 'sheet' | 'maps' | 'derived'> {
  const sheet = listed === undefined ? { kind } : { kind, quickFacts: { mainMap: { value: listed } } }
  return {
    kind,
    sheet: sheet as unknown as PageView['sheet'],
    maps,
    ...(derived ? { derived } : {}),
  }
}

const vale: MapRow = { id: 'm1', title: 'The Vale' }
const roads: MapRow = { id: 'm2', title: 'Trade roads' }
const world: MapRow = { id: 'm3', title: 'The world' }
const abbey: MapRow = { id: 'm4', title: 'Abbey floor plan' }

/** What a "Show on map" result names: the placement (`pin:id`, `area:id`) or the map to open. */
function shown(page: Pick<PageView, 'kind' | 'sheet' | 'maps' | 'derived'>): string | undefined {
  const place = placeOnMap(page)
  if (!place) return undefined
  return place.kind === 'placement'
    ? `${place.placement.kind}:${place.placement.id}@${place.placement.map.id}`
    : `open:${place.map.id}`
}

describe('fieldMaps (ADR-136)', () => {
  it('lists the maps field in the DM’s order, not by title', () => {
    expect(fieldMaps(viewed(['m2', 'm1'], [vale, roads]))).toStrictEqual([roads, vale])
  })

  it('leaves out maps without a title: deleted, or not the viewer’s to see', () => {
    expect(fieldMaps(viewed(['m9', 'm1'], [vale]))).toStrictEqual([vale])
  })

  it('has none for a kind without a maps field, or an empty field', () => {
    expect(fieldMaps(viewed(undefined, [vale], undefined, 'character'))).toStrictEqual([])
    expect(fieldMaps(viewed(undefined, [vale]))).toStrictEqual([])
  })

  it('knows the kinds with a maps field from their metadata', () => {
    expect(hasMapField('region')).toBe(true)
    expect(hasMapField('site')).toBe(true)
    expect(hasMapField('character')).toBe(false)
    expect(hasMapField('sessionLog')).toBe(false)
  })
})

describe('placeOnMap (ADR-138)', () => {
  it.each<{
    rule: string
    page: Pick<PageView, 'kind' | 'sheet' | 'maps' | 'derived'>
    expected: string | undefined
  }>([
    {
      rule: '1: the first listed map with a placement, in the DM’s order',
      page: viewed(['m2', 'm1'], [vale, roads], {
        pins: [pin('m1', 'The Vale', 'p1', 'Keep'), pin('m2', 'Trade roads', 'p2', 'Keep')],
      }),
      expected: 'pin:p2@m2',
    },
    {
      rule: '1: a listed map without a placement is passed over',
      page: viewed(['m1', 'm2'], [vale, roads], { pins: [pin('m2', 'Trade roads', 'p2', 'Keep')] }),
      expected: 'pin:p2@m2',
    },
    {
      rule: '1: on that map, an area before a pin',
      page: viewed(['m1'], [vale], {
        pins: [pin('m1', 'The Vale', 'p1', 'A keep')],
        areas: [area('m1', 'The Vale', 'a1', 'Woods')],
      }),
      expected: 'area:a1@m1',
    },
    {
      rule: '1: a listed map that depicts the page is passed over',
      page: viewed(['m1', 'm2'], [vale, roads], {
        maps: [vale],
        areas: [area('m1', 'The Vale', 'a1', 'Woods')],
        pins: [pin('m2', 'Trade roads', 'p2', 'Keep')],
      }),
      expected: 'pin:p2@m2',
    },
    {
      rule: '1: a listed map wins over a placement earlier in the "On maps" order',
      page: viewed(['m2'], [roads], {
        areas: [area('m3', 'The world', 'a3', 'Vale'), area('m2', 'Trade roads', 'a2', 'Vale')],
      }),
      expected: 'area:a2@m2',
    },
    {
      rule: '2: else the first placement in the "On maps" order, pin or area',
      page: viewed(['m1'], [vale], {
        pins: [pin('m3', 'The world', 'p3', 'A keep')],
        areas: [area('m3', 'The world', 'a3', 'Vale'), area('m2', 'Trade roads', 'a2', 'Vale')],
      }),
      expected: 'pin:p3@m3',
    },
    {
      rule: '2: placements on maps depicting the page are passed over',
      page: viewed(undefined, [], {
        maps: [vale],
        pins: [pin('m1', 'The Vale', 'p1', 'Keep')],
        areas: [area('m2', 'Trade roads', 'a2', 'Vale')],
      }),
      expected: 'area:a2@m2',
    },
    {
      rule: '2: for any kind of page, without a maps field',
      page: viewed(undefined, [], { pins: [pin('m2', 'Trade roads', 'p2', 'Mira')] }, 'character'),
      expected: 'pin:p2@m2',
    },
    {
      rule: '3: else the first listed map, opened as it is',
      page: viewed(['m2', 'm1'], [vale, roads], { maps: [world] }),
      expected: 'open:m2',
    },
    {
      rule: '3: the first listed map even when it depicts the page',
      page: viewed(['m1'], [vale], { maps: [vale], pins: [pin('m1', 'The Vale', 'p1', 'Keep')] }),
      expected: 'open:m1',
    },
    {
      rule: '3: else the first map depicting the page',
      page: viewed(undefined, [], {
        maps: [abbey, world],
        areas: [area('m4', 'Abbey floor plan', 'a4', 'Nave')],
      }),
      expected: 'open:m4',
    },
    {
      rule: 'else nothing',
      page: viewed(undefined, []),
      expected: undefined,
    },
  ])('$rule', ({ page, expected }) => {
    expect(shown(page)).toBe(expected)
  })

  it('never names a map the viewer’s projection left out', () => {
    // A player's sheet and lists hold only what they may see: the hidden map m9 is in neither.
    // A DM's stored list can still name a deleted map; without a title it is passed over too.
    const player = viewed(['m2'], [roads], { pins: [pin('m2', 'Trade roads', 'p2', 'Keep')] })
    const dm = viewed(['m9', 'm2'], [roads], { pins: [pin('m2', 'Trade roads', 'p2', 'Keep')] })
    expect(shown(player)).toBe('pin:p2@m2')
    expect(shown(dm)).toBe('pin:p2@m2')
    expect(shown(viewed(['m9'], []))).toBeUndefined()
  })

  it('gives the placement itself, for its link and its map’s title', () => {
    const place = placeOnMap(viewed(['m2'], [roads], { areas: [area('m2', 'Trade roads', 'a2', 'Vale')] }))
    expect(place).toStrictEqual({
      kind: 'placement',
      placement: { kind: 'area', id: 'a2', label: 'Vale', map: roads },
    })
  })
})
