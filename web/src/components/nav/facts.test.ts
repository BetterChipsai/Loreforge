import { describe, expect, it } from 'vitest'

import type { PageListItem } from '@/api/relations'

import { filterOptions, sessionNumber, tagOptions } from './facts'

function item(id: string, facts: PageListItem['facts'], tags: string[] = []): PageListItem {
  return { id, title: id, slug: id, kind: 'character', facts, tags: tags.map((name) => ({ name })) }
}

describe('list filters', () => {
  const items = [
    item('a', [{ key: 'quickFacts.characterType', value: { choice: { key: 'deity' } } }], ['north']),
    item(
      'b',
      [{ key: 'quickFacts.characterType', value: { choice: { other: 'Golem' } } }],
      ['north', 'cult'],
    ),
    item('c', [{ key: 'quickFacts.characterType', value: { choice: { key: 'npc' } } }]),
    item('d', [{ key: 'quickFacts.status', value: { choice: { key: 'alive' } } }]),
    item('e', [{ key: 'quickFacts.characterType', value: { choice: { key: 'npc' } } }]),
  ]

  it('offers only the values on visible pages: catalogue order first, then own values', () => {
    const types = filterOptions(items, 'character', 'type')
    expect(types.map((option) => option.value)).toEqual([
      ...types.filter((option) => option.optionKey).map((option) => option.value),
      'Golem',
    ])
    expect(types).toContainEqual({ value: 'npc', optionKey: 'npc' })
    expect(types).toContainEqual({ value: 'deity', optionKey: 'deity' })
    expect(types).toHaveLength(3)
    expect(filterOptions(items, 'character', 'status')).toEqual([{ value: 'alive', optionKey: 'alive' }])
  })

  it('offers nothing for kinds without that filter', () => {
    expect(filterOptions(items, 'sessionLog', 'status')).toEqual([])
  })

  it('collects the visible tags once each, sorted', () => {
    expect(tagOptions(items)).toEqual(['cult', 'north'])
  })

  it('reads a session number only when it is visible', () => {
    const session: PageListItem = {
      ...item('s', [{ key: 'session.number', value: { number: 7 } }]),
      kind: 'sessionLog',
    }
    expect(sessionNumber(session)).toBe(7)
    expect(sessionNumber({ ...session, facts: [] })).toBeUndefined()
  })
})
