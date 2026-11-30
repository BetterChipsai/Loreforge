import { describe, expect, it } from 'vitest'

import type { Audience } from '@/api/content'
import { mapSpace, toLatLng, toLeafletZoom } from '@/maps/mapCoords'

import {
  activeFloor,
  areaEffective,
  areasOn,
  containerAudience,
  defaultOverlayIds,
  findArea,
  isBlankDoc,
  isProcessing,
  isSealed,
  linkChoice,
  linkedMapId,
  linkedPageId,
  matchParts,
  parseCoordinate,
  parseOffset,
  parseSize,
  pinEffective,
  partPageParent,
  pinPageParent,
  pinsOn,
  sharedAudience,
  viewportOf,
  withAreaShape,
  withPinMoved,
} from './editorModel'
import { ALL, DM, testArea, testFloor, testGroup, testMap, testPin } from './testing'

const mira: Audience = { kind: 'players', players: ['mira'] }
const both: Audience = { kind: 'players', players: ['mira', 'tobin'] }

describe('floors and pins', () => {
  const map = testMap({
    layers: [
      testFloor('mines'),
      { ...testFloor('borders'), kind: 'overlay', defaultOn: true },
      { ...testFloor('roads'), kind: 'overlay', defaultOn: false },
    ],
    pins: [testPin('town'), testPin('shaft', { floorId: 'mines' })],
  })

  it('edits the chosen floor while it exists, else the base image', () => {
    expect(activeFloor(map, 'mines')).toBe('mines')
    expect(activeFloor(map, null)).toBeNull()
    expect(activeFloor(map, 'gone')).toBeNull()
    // An overlay is not a floor.
    expect(activeFloor(map, 'borders')).toBeNull()
  })

  it('lists the pins of one floor', () => {
    expect(pinsOn(map, null).map((pin) => pin.id)).toEqual(['town'])
    expect(pinsOn(map, 'mines').map((pin) => pin.id)).toEqual(['shaft'])
  })

  it('lists the areas of one floor, and finds one by id', () => {
    const drawn = testMap({ ...map, areas: [testArea('kingdom'), testArea('cellar', { floorId: 'mines' })] })
    expect(areasOn(drawn, null).map((area) => area.id)).toEqual(['kingdom'])
    expect(areasOn(drawn, 'mines').map((area) => area.id)).toEqual(['cellar'])
    expect(areasOn(map, null)).toEqual([])
    expect(findArea(drawn, 'cellar')?.floorId).toBe('mines')
    expect(findArea(drawn, 'gone')).toBeUndefined()
    expect(findArea(map, 'kingdom')).toBeUndefined()
  })

  it('gives one area a new shape and leaves the rest', () => {
    const drawn = testMap({ ...map, areas: [testArea('kingdom'), testArea('cellar', { floorId: 'mines' })] })
    const circle = { kind: 'circle' as const, x: 500, y: 400, radius: 30 }
    const reshaped = withAreaShape(drawn, 'kingdom', circle)
    expect(findArea(reshaped, 'kingdom')?.shape).toEqual(circle)
    expect(findArea(reshaped, 'cellar')?.shape).toEqual(testArea('cellar').shape)
    expect(findArea(drawn, 'kingdom')?.shape).toEqual(testArea('kingdom').shape)
  })

  it('starts with the overlays that are on by default', () => {
    expect([...defaultOverlayIds(map)]).toEqual(['borders'])
  })

  it('moves one pin and leaves the rest', () => {
    const moved = withPinMoved(map, 'town', 7, 8)
    expect(moved.pins?.find((pin) => pin.id === 'town')).toMatchObject({ x: 7, y: 8 })
    expect(moved.pins?.find((pin) => pin.id === 'shaft')).toMatchObject({ x: 100, y: 50 })
    expect(map.pins?.[0]).toMatchObject({ x: 100, y: 50 })
  })
})

describe('processing', () => {
  it('polls while the base image or a layer image is processed', () => {
    const base = testMap()
    expect(isProcessing(base)).toBe(false)
    expect(isProcessing(undefined)).toBe(false)
    const pending = { id: 'p', status: 'processing' as const, progress: 40, width: 1, height: 1 }
    expect(isProcessing(testMap({ dm: { ...base.dm!, pendingImage: pending } }))).toBe(true)
    expect(
      isProcessing(testMap({ dm: { ...base.dm!, pendingImage: { ...pending, status: 'failed' } } })),
    ).toBe(false)
    const layer = testFloor('mines', { dm: { audience: ALL, effectiveAudience: ALL, pendingImage: pending } })
    expect(isProcessing(testMap({ layers: [layer] }))).toBe(true)
  })
})

describe('audiences', () => {
  const map = testMap({
    dm: { ...testMap().dm!, effectiveAudience: both },
    groups: [testGroup('towns', { dm: { audience: mira, effectiveAudience: mira } })],
    layers: [testFloor('mines', { dm: { audience: ALL, effectiveAudience: both } })],
  })

  it('narrows a pin by its map, group and floor', () => {
    expect(containerAudience(map, {})).toEqual(both)
    expect(containerAudience(map, { groupId: 'towns' })).toEqual(mira)
    expect(containerAudience(map, { floorId: 'mines' })).toEqual(both)
    expect(pinEffective(map, testPin('a', { groupId: 'towns' }), ALL)).toEqual(mira)
    expect(pinEffective(map, testPin('a'), DM)).toEqual(DM)
  })

  it('fails closed for a group or floor that is named but missing', () => {
    expect(containerAudience(map, { groupId: 'gone' })).toEqual(DM)
    expect(containerAudience(map, { floorId: 'gone' })).toEqual(DM)
  })

  it('narrows an area by its map, group and floor, failing closed for missing ones', () => {
    expect(areaEffective(map, testArea('r', { groupId: 'towns' }), ALL)).toEqual(mira)
    expect(areaEffective(map, testArea('r', { floorId: 'mines' }), ALL)).toEqual(both)
    expect(areaEffective(map, testArea('r'), ALL)).toEqual(both)
    expect(areaEffective(map, testArea('r', { groupId: 'gone' }), ALL)).toEqual(DM)
    expect(areaEffective(map, testArea('r', { floorId: 'gone' }), ALL)).toEqual(DM)
  })

  it('seals pins not every player can see', () => {
    expect(isSealed(testPin('a', {}, ALL))).toBe(false)
    expect(isSealed(testPin('a', {}, mira))).toBe(true)
    expect(isSealed(testPin('a', { dm: null }))).toBe(false)
  })

  it('starts a bulk reveal from the audience the pins share', () => {
    expect(sharedAudience([testPin('a', {}, both), testPin('b', {}, both)])).toEqual(both)
    expect(sharedAudience([testPin('a', {}, both), testPin('b', {}, ALL)])).toEqual(DM)
    expect(sharedAudience([])).toEqual(DM)
    // Pins and areas selected together.
    expect(sharedAudience([testPin('a', {}, both), testArea('r', {}, both)])).toEqual(both)
    expect(sharedAudience([testPin('a', {}, both), testArea('r', {}, ALL)])).toEqual(DM)
  })
})

describe('descriptions and links', () => {
  it('treats a document without text or mentions as blank', () => {
    expect(isBlankDoc(null)).toBe(true)
    expect(isBlankDoc({ type: 'doc', content: [{ type: 'paragraph' }] })).toBe(true)
    expect(
      isBlankDoc({ type: 'doc', content: [{ type: 'paragraph', content: [{ type: 'text', text: '  ' }] }] }),
    ).toBe(true)
    expect(
      isBlankDoc({ type: 'doc', content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Hi' }] }] }),
    ).toBe(false)
    expect(
      isBlankDoc({
        type: 'doc',
        content: [{ type: 'paragraph', content: [{ type: 'mention', attrs: { id: 'p', label: 'P' } }] }],
      }),
    ).toBe(false)
  })

  it('reads what a pin links to', () => {
    expect(linkChoice(undefined)).toBe('none')
    expect(linkChoice({ page: 'p' })).toBe('page')
    expect(linkChoice({ map: 'm' })).toBe('map')
    expect(linkedPageId({ page: 'p' })).toBe('p')
    expect(linkedPageId({ map: 'm' })).toBeUndefined()
    expect(linkedMapId({ map: 'm' })).toBe('m')
  })

  it('puts a page made from a pin under the depicted page where its kind may sit', () => {
    const map = testMap({ depicts: { id: 'vale', title: 'The Vale', slug: 'the-vale', kind: 'region' } })
    expect(pinPageParent(map, 'site')?.id).toBe('vale')
    expect(pinPageParent(map, 'region')?.id).toBe('vale')
    expect(pinPageParent(map, 'character')).toBeUndefined()
    expect(pinPageParent(testMap(), 'site')).toBeUndefined()
    // Areas make regions; a region may sit under the region a map shows.
    expect(partPageParent(map, 'region')?.id).toBe('vale')
    const town = testMap({ depicts: { id: 'town', title: 'Emberfall', slug: 'emberfall', kind: 'site' } })
    expect(partPageParent(town, 'region')).toBeUndefined()
  })
})

describe('the list of pins and areas', () => {
  it('finds pins by label in any case, sorted', () => {
    const pins = [testPin('b', { label: 'Old tower' }), testPin('a', { label: 'Emberfall' })]
    expect(matchParts(pins, '').map((pin) => pin.label)).toEqual(['Emberfall', 'Old tower'])
    expect(matchParts(pins, ' TOW ').map((pin) => pin.label)).toEqual(['Old tower'])
  })

  it('finds areas the same way', () => {
    const areas = [testArea('w', { label: 'Witchwood' }), testArea('e', { label: 'Emberreach' })]
    expect(matchParts(areas, 'reach').map((area) => area.id)).toEqual(['e'])
    expect(matchParts(areas, '').map((area) => area.id)).toEqual(['e', 'w'])
  })
})

describe('coordinates', () => {
  it('turns the Leaflet view into a viewport on the image', () => {
    const space = mapSpace({ width: 2000, height: 1000, nativeZoom: 3 })
    const [lat, lng] = toLatLng(space, 500, 250)
    expect(viewportOf(space, lat, lng, toLeafletZoom(space, -1))).toEqual({ x: 500, y: 250, zoom: -1 })
    // A centre beyond the image is kept on it.
    const [farLat, farLng] = toLatLng(space, 2500, -10)
    expect(viewportOf(space, farLat, farLng, 3)).toMatchObject({ x: 2000, y: 0 })
  })

  it('reads typed coordinates on the image', () => {
    expect(parseCoordinate('12', 100)).toBe(12)
    expect(parseCoordinate('12,5', 100)).toBe(12.5)
    expect(parseCoordinate('', 100)).toBeUndefined()
    expect(parseCoordinate('abc', 100)).toBeUndefined()
    expect(parseCoordinate('101', 100)).toBeUndefined()
    expect(parseCoordinate('-1', 100)).toBeUndefined()
  })

  it('reads typed sizes from 1 pixel, and moves either way', () => {
    expect(parseSize('12,5', 100)).toBe(12.5)
    expect(parseSize('1', 100)).toBe(1)
    expect(parseSize('0', 100)).toBeUndefined()
    expect(parseSize('0.5', 100)).toBeUndefined()
    expect(parseSize('101', 100)).toBeUndefined()
    expect(parseSize('', 100)).toBeUndefined()
    expect(parseOffset('-20')).toBe(-20)
    expect(parseOffset('−20')).toBe(-20)
    expect(parseOffset('3,5')).toBe(3.5)
    expect(parseOffset('')).toBeUndefined()
    expect(parseOffset('left')).toBeUndefined()
  })
})
