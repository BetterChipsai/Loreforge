import { describe, expect, it } from 'vitest'

import { placeKey } from '@/maps/places'

import {
  checkPlace,
  clickPlace,
  EMPTY_SELECTION,
  idsOf,
  isEmpty,
  openOf,
  type PlaceSelection,
  prune,
  selectAll,
  selectOnly,
} from './selection'

const ids = (selection: PlaceSelection) => [...selection.ids].sort()
const pin = (id: string) => placeKey('pin', id)
const area = (id: string) => placeKey('area', id)

describe('place selection', () => {
  it('selects one pin and opens it on a plain click', () => {
    const selection = clickPlace(selectAll([pin('a'), pin('b')]), pin('c'), false)
    expect(ids(selection)).toEqual(['pin:c'])
    expect(selection.open).toBe('pin:c')
  })

  it('adds and removes pins on Shift or Ctrl clicks, and opens a lone one', () => {
    let selection = clickPlace(EMPTY_SELECTION, pin('a'), false)
    selection = clickPlace(selection, pin('b'), true)
    expect(ids(selection)).toEqual(['pin:a', 'pin:b'])
    expect(selection.open).toBeNull()

    selection = clickPlace(selection, pin('c'), true)
    expect(ids(selection)).toEqual(['pin:a', 'pin:b', 'pin:c'])

    selection = clickPlace(selection, pin('a'), true)
    selection = clickPlace(selection, pin('b'), true)
    expect(ids(selection)).toEqual(['pin:c'])
    expect(selection.open).toBe('pin:c')

    selection = clickPlace(selection, pin('c'), true)
    expect(isEmpty(selection)).toBe(true)
    expect(selection.open).toBeNull()
  })

  it('checks pins in the list without opening any, even a single one', () => {
    let selection = checkPlace(EMPTY_SELECTION, pin('a'), true)
    expect(ids(selection)).toEqual(['pin:a'])
    expect(selection.open).toBeNull()
    selection = checkPlace(selection, pin('b'), true)
    selection = checkPlace(selection, pin('a'), false)
    expect(ids(selection)).toEqual(['pin:b'])
    expect(selection.open).toBeNull()
  })

  it('checking from an open pin goes back to the list', () => {
    const selection = checkPlace(selectOnly(pin('a')), pin('b'), true)
    expect(ids(selection)).toEqual(['pin:a', 'pin:b'])
    expect(selection.open).toBeNull()
  })

  it('selects all listed pins', () => {
    expect(ids(selectAll([pin('b'), pin('a')]))).toEqual(['pin:a', 'pin:b'])
    expect(selectAll([]).open).toBeNull()
  })

  it('drops pins that are gone, and keeps the same object when none are', () => {
    const selection = selectAll([pin('a'), pin('b')])
    expect(prune(selection, () => true)).toBe(selection)
    expect(ids(prune(selection, (key) => key === 'pin:b'))).toEqual(['pin:b'])
    expect(prune(selection, () => false)).toBe(EMPTY_SELECTION)

    const open = selectOnly(pin('a'))
    expect(prune(open, (key) => key !== 'pin:a')).toBe(EMPTY_SELECTION)
  })
})

describe('selection keys (ADR-135)', () => {
  it('keeps a pin and an area with the same id apart', () => {
    let selection = clickPlace(EMPTY_SELECTION, pin('x'), false)
    selection = clickPlace(selection, area('x'), true)
    expect(ids(selection)).toEqual(['area:x', 'pin:x'])
    expect(selection.open).toBeNull()

    // Shift-clicking the pin again takes out the pin only; the lone area opens.
    selection = clickPlace(selection, pin('x'), true)
    expect(ids(selection)).toEqual(['area:x'])
    expect(selection.open).toBe('area:x')
  })

  it('hands out the ids of one kind, in the order they were selected', () => {
    const selection = selectAll([pin('b'), area('m'), pin('a'), area('n')])
    expect(idsOf(selection, 'pin')).toEqual(['b', 'a'])
    expect(idsOf(selection, 'area')).toEqual(['m', 'n'])
    expect(idsOf(EMPTY_SELECTION, 'pin')).toEqual([])
  })

  it('says which pin or area is open, by kind', () => {
    expect(openOf(selectOnly(pin('a')), 'pin')).toBe('a')
    expect(openOf(selectOnly(pin('a')), 'area')).toBeNull()
    expect(openOf(selectOnly(area('a')), 'area')).toBe('a')
    expect(openOf(selectAll([pin('a')]), 'pin')).toBeNull()
  })

  it('prunes pins and areas by their keys', () => {
    const selection = selectAll([pin('a'), area('a')])
    expect(ids(prune(selection, (key) => key.startsWith('area:')))).toEqual(['area:a'])
  })
})
