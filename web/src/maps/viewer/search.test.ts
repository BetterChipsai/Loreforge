import { describe, expect, it } from 'vitest'

import { pin } from './fixtures'
import { foldText, searchPins } from './search'

const pins = [
  pin({ id: '1', label: 'Old Tower' }),
  pin({ id: '2', label: 'Élan Gate' }),
  pin({ id: '3', label: 'Tower of Brass' }),
  pin({ id: '4', label: 'Mühlenweg' }),
  pin({ id: '5', label: 'Watchtower' }),
]
const labels = (found: { pins: { label: string }[] }) => found.pins.map((item) => item.label)

describe('pin search', () => {
  it('folds case and accents', () => {
    expect(foldText('  Élan GATE ')).toBe('elan gate')
    expect(foldText('Mühlenweg')).toBe('muhlenweg')
  })

  it('finds labels containing the query, ignoring case and accents', () => {
    expect(labels(searchPins(pins, 'elan'))).toEqual(['Élan Gate'])
    expect(labels(searchPins(pins, 'ÉLAN'))).toEqual(['Élan Gate'])
    expect(labels(searchPins(pins, 'muhl'))).toEqual(['Mühlenweg'])
    expect(searchPins(pins, 'nothing here')).toEqual({ pins: [], total: 0 })
  })

  it('puts labels starting with the query first, then the rest, each by label', () => {
    expect(labels(searchPins(pins, 'tower'))).toEqual(['Tower of Brass', 'Old Tower', 'Watchtower'])
  })

  it('returns the first matches and counts them all', () => {
    const found = searchPins(pins, 'tower', 2)
    expect(labels(found)).toEqual(['Tower of Brass', 'Old Tower'])
    expect(found.total).toBe(3)
  })
})
