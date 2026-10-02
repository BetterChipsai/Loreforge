import { describe, expect, it } from 'vitest'

import {
  checkPin,
  clickPin,
  EMPTY_SELECTION,
  isEmpty,
  prune,
  selectAll,
  selectOnly,
  type PinSelection,
} from './selection'

const ids = (selection: PinSelection) => [...selection.ids].sort()

describe('pin selection', () => {
  it('selects one pin and opens it on a plain click', () => {
    const selection = clickPin(selectAll(['a', 'b']), 'c', false)
    expect(ids(selection)).toEqual(['c'])
    expect(selection.open).toBe('c')
  })

  it('adds and removes pins on Shift or Ctrl clicks, and opens a lone one', () => {
    let selection = clickPin(EMPTY_SELECTION, 'a', false)
    selection = clickPin(selection, 'b', true)
    expect(ids(selection)).toEqual(['a', 'b'])
    expect(selection.open).toBeNull()

    selection = clickPin(selection, 'c', true)
    expect(ids(selection)).toEqual(['a', 'b', 'c'])

    selection = clickPin(selection, 'a', true)
    selection = clickPin(selection, 'b', true)
    expect(ids(selection)).toEqual(['c'])
    expect(selection.open).toBe('c')

    selection = clickPin(selection, 'c', true)
    expect(isEmpty(selection)).toBe(true)
    expect(selection.open).toBeNull()
  })

  it('checks pins in the list without opening any, even a single one', () => {
    let selection = checkPin(EMPTY_SELECTION, 'a', true)
    expect(ids(selection)).toEqual(['a'])
    expect(selection.open).toBeNull()
    selection = checkPin(selection, 'b', true)
    selection = checkPin(selection, 'a', false)
    expect(ids(selection)).toEqual(['b'])
    expect(selection.open).toBeNull()
  })

  it('checking from an open pin goes back to the list', () => {
    const selection = checkPin(selectOnly('a'), 'b', true)
    expect(ids(selection)).toEqual(['a', 'b'])
    expect(selection.open).toBeNull()
  })

  it('selects all listed pins', () => {
    expect(ids(selectAll(['b', 'a']))).toEqual(['a', 'b'])
    expect(selectAll([]).open).toBeNull()
  })

  it('drops pins that are gone, and keeps the same object when none are', () => {
    const selection = selectAll(['a', 'b'])
    expect(prune(selection, () => true)).toBe(selection)
    expect(ids(prune(selection, (id) => id === 'b'))).toEqual(['b'])
    expect(prune(selection, () => false)).toBe(EMPTY_SELECTION)

    const open = selectOnly('a')
    expect(prune(open, (id) => id !== 'a')).toBe(EMPTY_SELECTION)
  })
})
