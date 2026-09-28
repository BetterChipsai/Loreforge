import { describe, expect, it } from 'vitest'

import type { RelationView } from '@/api/relations'

import { kindMeta } from '../meta'
import { familyOf, relationsOf } from './select'

function relation(
  id: string,
  kind: RelationView['kind'],
  direction: RelationView['direction'],
): RelationView {
  return { id, kind, direction, other: { id: `page-${id}`, title: id, slug: id, kind: 'character' } }
}

describe('relation selection', () => {
  const relations = [
    relation('mum', 'parentOf', 'incoming'),
    relation('kid', 'parentOf', 'outgoing'),
    relation('sis', 'siblingOf', 'outgoing'),
    relation('bro', 'siblingOf', 'incoming'),
    relation('wife', 'spouseOf', 'incoming'),
    relation('pal', 'friendOf', 'outgoing'),
  ]

  it('derives family from the visible relations, both ways for symmetric kinds', () => {
    const family = familyOf(relations)
    expect(family.parents.map((page) => page.title)).toEqual(['mum'])
    expect(family.children.map((page) => page.title)).toEqual(['kid'])
    expect(family.siblings.map((page) => page.title)).toEqual(['sis', 'bro'])
    expect(family.spouses.map((page) => page.title)).toEqual(['wife'])
  })

  it('gives a relation-backed field only its kinds, from its side', () => {
    const field = kindMeta('sessionLog').relationFields.find((candidate) => candidate.key === 'pcsPresent')
    if (!field) throw new Error('pcsPresent is missing')
    const featured = [
      relation('hero', 'featuresCharacter', 'outgoing'),
      relation('log', 'featuresCharacter', 'incoming'),
    ]
    expect(relationsOf(field, [...relations, ...featured]).map((shown) => shown.id)).toEqual(['hero'])
  })

  it('tells fields of one relation kind apart by the other page’s kind', () => {
    const ruled = (id: string, kind: RelationView['other']['kind']) => ({
      ...relation(id, 'rules', 'incoming'),
      other: { id, title: id, slug: id, kind },
    })
    const base = {
      group: 'quickFacts',
      after: null,
      kinds: ['rules'] as const,
      side: 'target' as const,
      max: null,
    }
    const ruler = { ...base, key: 'ruler', other: { only: ['character'] as const } }
    const council = { ...base, key: 'council', other: { only: ['generic'] as const } }
    const both = [ruled('queen', 'character'), ruled('senate', 'generic')]
    expect(relationsOf(ruler, both).map((shown) => shown.id)).toEqual(['queen'])
    expect(relationsOf(council, both).map((shown) => shown.id)).toEqual(['senate'])
  })
})
