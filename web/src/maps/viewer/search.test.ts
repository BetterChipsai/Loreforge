import { describe, expect, it } from 'vitest'

import { area, pin } from './fixtures'
import { foldText, searchParts } from './search'

const pins = [
  pin({ id: '1', label: 'Old Tower' }),
  pin({ id: '2', label: 'Élan Gate' }),
  pin({ id: '3', label: 'Tower of Brass' }),
  pin({ id: '4', label: 'Mühlenweg' }),
  pin({ id: '5', label: 'Watchtower' }),
]
const labels = (found: { items: { label: string }[] }) => found.items.map((item) => item.label)

describe('pin and area search', () => {
  it('folds case and accents', () => {
    expect(foldText('  Élan GATE ')).toBe('elan gate')
    expect(foldText('Mühlenweg')).toBe('muhlenweg')
  })

  it('finds labels containing the query, ignoring case and accents', () => {
    expect(labels(searchParts(pins, 'elan'))).toEqual(['Élan Gate'])
    expect(labels(searchParts(pins, 'ÉLAN'))).toEqual(['Élan Gate'])
    expect(labels(searchParts(pins, 'muhl'))).toEqual(['Mühlenweg'])
    expect(searchParts(pins, 'nothing here')).toEqual({ items: [], total: 0 })
  })

  it('puts labels starting with the query first, then the rest, each by label', () => {
    expect(labels(searchParts(pins, 'tower'))).toEqual(['Tower of Brass', 'Old Tower', 'Watchtower'])
  })

  it('returns the first matches and counts them all', () => {
    const found = searchParts(pins, 'tower', 2)
    expect(labels(found)).toEqual(['Tower of Brass', 'Old Tower'])
    expect(found.total).toBe(3)
  })

  it('mixes pins and areas, pins first among equal labels, then by id', () => {
    const places = [
      { kind: 'area' as const, ...area({ id: 'a2', label: 'Ford' }) },
      { kind: 'pin' as const, ...pin({ id: 'p9', label: 'Ford' }) },
      { kind: 'area' as const, ...area({ id: 'a1', label: 'Ford' }) },
      { kind: 'area' as const, ...area({ id: 'a3', label: 'Fordwater marsh' }) },
      { kind: 'pin' as const, ...pin({ id: 'p1', label: 'Old ford' }) },
    ]
    const found = searchParts(places, 'ford')
    expect(found.items.map((item) => `${item.kind}:${item.id}`)).toEqual([
      'pin:p9',
      'area:a1',
      'area:a2',
      'area:a3',
      'pin:p1',
    ])
    expect(searchParts([...places].reverse(), 'ford').items).toEqual(found.items)
  })
})
