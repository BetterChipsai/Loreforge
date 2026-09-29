import { describe, expect, it } from 'vitest'

import { resources } from '@/i18n'

import {
  ALL_KINDS,
  type FieldMeta,
  groupEntries,
  kindMeta,
  orderEntries,
  PANEL_GROUPS,
  type RelationFieldMeta,
  relationKinds,
} from './meta'

type Tree = { [key: string]: string | Tree }

function lookup(tree: unknown, path: string): unknown {
  return path.split('.').reduce<unknown>((node, key) => (node as Tree | undefined)?.[key], tree)
}

/** Every key the kind and relation UIs build at run time, for one kind. */
function expectedKeys(kind: (typeof ALL_KINDS)[number]): string[] {
  const meta = kindMeta(kind)
  const keys = [`kinds.${kind}.name`, `kinds.${kind}.plural`]
  for (const group of meta.groups) {
    keys.push(`kinds.${kind}.groups.${group.key}`)
    for (const field of group.fields) {
      keys.push(`kinds.${kind}.fields.${field.key}.label`)
      if (field.type === 'richText') keys.push(`kinds.${kind}.fields.${field.key}.prompt`)
      for (const option of field.options ?? [])
        keys.push(`kinds.${kind}.fields.${field.key}.options.${option}`)
      for (const group of field.optionGroups ?? [])
        keys.push(`kinds.${kind}.fields.${field.key}.optionGroups.${group.key}`)
    }
  }
  for (const field of meta.relationFields) keys.push(`kinds.${kind}.fields.${field.key}.label`)
  return keys
}

describe('kind and relation labels', () => {
  for (const language of ['en', 'de'] as const) {
    it(`${language}: every kind, group, field, prompt and option has a label`, () => {
      const missing = ALL_KINDS.flatMap(expectedKeys).filter((key) => {
        const value = lookup(resources[language], key)
        return typeof value !== 'string' || value.trim() === ''
      })
      expect(missing).toEqual([])
    })

    it(`${language}: every relation kind reads both ways, with groups and notes`, () => {
      const keys = relationKinds().flatMap((meta) => [
        `relations.kinds.${meta.kind}.forward`,
        `relations.kinds.${meta.kind}.inverse`,
      ])
      keys.push(...PANEL_GROUPS.map((group) => `relations.panelGroups.${group}`))
      for (const note of [
        'nicknames',
        'reason',
        'commonalities',
        'acquaintances',
        'legalStatus',
        'sharedSecrets',
      ])
        keys.push(`relations.notes.${note}`)
      for (const kind of ['bornIn', 'residesIn', 'currentlyAt', 'worksAt'])
        keys.push(`relations.residentKinds.${kind}`)
      const missing = keys.filter((key) => typeof lookup(resources[language], key) !== 'string')
      expect(missing).toEqual([])
    })
  }

  it('lists every relation kind in exactly one panel group', () => {
    for (const meta of relationKinds()) expect(PANEL_GROUPS).toContain(meta.group)
  })

  it('exports containment from the Rust rules', () => {
    expect(kindMeta('site').allowedParents).toEqual(['region', 'site'])
    expect(kindMeta('character').allowedParents).toEqual([])
    expect(kindMeta('region').allowedChildren).toEqual(['region', 'site'])
  })
})

describe('field order', () => {
  const field = (key: string): FieldMeta => ({
    key,
    type: 'text',
    custom: false,
    max: 200,
    defaultAudience: 'inherit',
  })
  const relation = (key: string, after: string | null): RelationFieldMeta => ({
    key,
    group: 'g',
    after,
    kinds: ['rules'],
    side: 'target',
    max: null,
    other: 'any',
  })
  const keys = (fields: FieldMeta[], relations: RelationFieldMeta[]) =>
    orderEntries(fields, relations).map((entry) => ('field' in entry ? entry.field.key : entry.relation.key))

  it('puts relation-backed fields after the field they name, even another relation field', () => {
    expect(
      keys(
        [field('a'), field('b')],
        [
          relation('first', null),
          relation('afterA', 'a'),
          relation('chained', 'afterA'),
          relation('lost', 'nowhere'),
        ],
      ),
    ).toEqual(['first', 'a', 'afterA', 'chained', 'b', 'lost'])
  })

  it('shows every field of every group exactly once', () => {
    for (const kind of ALL_KINDS) {
      for (const group of kindMeta(kind).groups) {
        const shown = groupEntries(kind, group.key).map((entry) =>
          'field' in entry ? entry.field.key : entry.relation.key,
        )
        const expected = [
          ...group.fields.map((candidate) => candidate.key),
          ...kindMeta(kind)
            .relationFields.filter((candidate) => candidate.group === group.key)
            .map((candidate) => candidate.key),
        ]
        expect([...shown].sort()).toEqual([...expected].sort())
      }
    }
  })
})
