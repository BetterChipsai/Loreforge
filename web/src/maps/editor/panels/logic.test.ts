import { describe, expect, it } from 'vitest'

import { area, dmMap, layer, pin } from './fixtures'
import {
  afterSave,
  areasInGroup,
  areasOnFloor,
  EMPTY_DOC,
  layerProcessing,
  moved,
  opacityPercent,
  parseDecimal,
  pinsInGroup,
  pinsOnFloor,
  scaleOf,
  type TextDraft,
  textChanges,
  textDirty,
  textDraftOf,
} from './logic'

describe('moved', () => {
  it('swaps a neighbour', () => {
    expect(moved(['a', 'b', 'c'], 'b', -1)).toEqual(['b', 'a', 'c'])
    expect(moved(['a', 'b', 'c'], 'b', 1)).toEqual(['a', 'c', 'b'])
  })

  it('does nothing at either end or for an unknown id', () => {
    expect(moved(['a', 'b'], 'a', -1)).toBeNull()
    expect(moved(['a', 'b'], 'b', 1)).toBeNull()
    expect(moved(['a', 'b'], 'x', 1)).toBeNull()
  })

  it('moves among alike ids only, keeping every id in the order', () => {
    const floors = new Set(['f1', 'f2'])
    const alike = (id: string) => floors.has(id)
    expect(moved(['f1', 'o1', 'f2', 'o2'], 'f2', -1, alike)).toEqual(['f2', 'o1', 'f1', 'o2'])
    expect(moved(['f1', 'o1', 'f2', 'o2'], 'f2', 1, alike)).toBeNull()
  })
})

describe('parseDecimal', () => {
  it('reads a point or a comma', () => {
    expect(parseDecimal('0.5')).toBe(0.5)
    expect(parseDecimal(' 0,25 ')).toBe(0.25)
    expect(parseDecimal('12')).toBe(12)
    expect(parseDecimal('.5')).toBe(0.5)
  })

  it('refuses anything else', () => {
    for (const text of ['', 'abc', '1.2.3', '-1', '1e3', '0x10']) expect(parseDecimal(text), text).toBeNull()
  })
})

describe('scaleOf', () => {
  it('is no scale when both fields are empty', () => {
    expect(scaleOf({ distance: ' ', unit: '' })).toBeNull()
  })

  it('takes a distance above zero and a short unit', () => {
    expect(scaleOf({ distance: '0,5', unit: ' miles ' })).toEqual({ distance: 0.5, unit: 'miles' })
  })

  it('is not a scale yet when something is missing or out of range', () => {
    expect(scaleOf({ distance: '2', unit: '' })).toBeUndefined()
    expect(scaleOf({ distance: '', unit: 'km' })).toBeUndefined()
    expect(scaleOf({ distance: '0', unit: 'km' })).toBeUndefined()
    expect(scaleOf({ distance: '2', unit: 'x'.repeat(21) })).toBeUndefined()
  })
})

describe('text drafts', () => {
  const map = dmMap({ title: 'Vale', baseLabel: 'Surface', scale: { distance: 2, unit: 'km' } })
  const saved = textDraftOf(map)

  it('starts from the map, with an empty description when it has none', () => {
    expect(saved).toEqual({
      title: 'Vale',
      baseLabel: 'Surface',
      description: EMPTY_DOC,
      scale: { distance: '2', unit: 'km' },
    })
  })

  it('sends only what changed', () => {
    expect(textChanges(saved, { ...saved, title: 'The Vale' })).toEqual({ title: 'The Vale' })
    expect(textChanges(saved, saved)).toEqual({})
  })

  it('clears a blank base label and an emptied scale', () => {
    const current: TextDraft = { ...saved, baseLabel: '  ', scale: { distance: '', unit: '' } }
    expect(textChanges(saved, current)).toEqual({ baseLabel: null, scale: null })
  })

  it('holds back a blank title and a half-typed scale', () => {
    const current: TextDraft = { ...saved, title: ' ', scale: { distance: '3', unit: '' } }
    expect(textChanges(saved, current)).toEqual({})
    expect(textDirty(saved, current)).toBe(true)
  })

  it('remembers only what was sent as saved', () => {
    const sent: TextDraft = { ...saved, title: 'The Vale', scale: { distance: '3', unit: '' } }
    const patch = textChanges(saved, sent)
    const next = afterSave(saved, sent, patch)
    expect(next.title).toBe('The Vale')
    expect(next.scale).toEqual(saved.scale)
    expect(textDirty(next, sent)).toBe(true)
  })
})

describe('map facts', () => {
  it('knows when a layer image is being processed', () => {
    const processing = layer('l1', 'floor', 'Mines', {
      dm: {
        audience: { kind: 'dm' },
        effectiveAudience: { kind: 'dm' },
        pendingImage: { id: 'i', status: 'processing', progress: 40, width: 1, height: 1 },
      },
    })
    expect(layerProcessing(dmMap({ layers: [processing] }))).toBe(true)
    expect(layerProcessing(dmMap({ layers: [layer('l2', 'overlay', 'Borders')] }))).toBe(false)
  })

  it('counts the pins on a floor and in a group', () => {
    const floor = layer('f1', 'floor', 'Mines')
    const map = dmMap({
      layers: [floor],
      pins: [
        pin('p1', 'A', { floorId: 'f1', groupId: 'g1' }),
        pin('p2', 'B', { groupId: 'g1' }),
        pin('p3', 'C'),
      ],
    })
    expect(pinsOnFloor(map, floor)).toBe(1)
    expect(pinsOnFloor(map, layer('o1', 'overlay', 'Borders'))).toBe(0)
    expect(pinsInGroup(map, 'g1')).toBe(2)
  })

  it('counts the areas on a floor and in a group', () => {
    const floor = layer('f1', 'floor', 'Mines')
    const map = dmMap({
      layers: [floor],
      pins: [pin('p1', 'A', { floorId: 'f1', groupId: 'g1' })],
      areas: [
        area('a1', 'Vale', { floorId: 'f1' }),
        area('a2', 'Wood', { floorId: 'f1', groupId: 'g1' }),
        area('a3', 'Marsh'),
      ],
    })
    expect(areasOnFloor(map, floor)).toBe(2)
    expect(areasOnFloor(map, layer('o1', 'overlay', 'Borders'))).toBe(0)
    expect(areasInGroup(map, 'g1')).toBe(1)
    expect(areasInGroup(map, 'g2')).toBe(0)
  })

  it('shows opacity in whole percent', () => {
    expect(opacityPercent(0.456)).toBe(46)
    expect(opacityPercent(1.2)).toBe(100)
  })
})
