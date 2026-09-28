import type { RelationView } from '@/api/relations'

import { allows, type RelationFieldMeta, relationMeta } from '../meta'

/**
 * The relations a relation-backed field shows: its kinds, from this page's end, with another page
 * of the kinds it names (a site's ruler is a character, its ruling organization an article).
 */
export function relationsOf(field: RelationFieldMeta, relations: readonly RelationView[]): RelationView[] {
  return relations.filter(
    (relation) =>
      field.kinds.includes(relation.kind) &&
      (relationMeta(relation.kind).symmetric ||
        relation.direction === (field.side === 'source' ? 'outgoing' : 'incoming')) &&
      allows(field.other, relation.other.kind),
  )
}

/** Family from the relations the viewer can see (SPEC §6.1 derived: parents, siblings…). */
export function familyOf(relations: readonly RelationView[]) {
  const others = (predicate: (relation: RelationView) => boolean) =>
    relations.filter(predicate).map((relation) => relation.other)
  return {
    parents: others((r) => r.kind === 'parentOf' && r.direction === 'incoming'),
    children: others((r) => r.kind === 'parentOf' && r.direction === 'outgoing'),
    siblings: others((r) => r.kind === 'siblingOf'),
    spouses: others((r) => r.kind === 'spouseOf'),
  }
}
