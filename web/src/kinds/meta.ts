import type { components } from '@/api/schema.gen'

import { KIND_META } from './meta.gen'

export type PageKind = components['schemas']['PageKind']
export type RelationKind = components['schemas']['RelationKind']
export type Audience = components['schemas']['Audience']

export type FieldType =
  | 'text'
  | 'longText'
  | 'richText'
  | 'number'
  | 'select'
  | 'multiSelect'
  | 'list'
  | 'date'
  | 'realDate'
  | 'account'
  | 'accounts'

export interface OptionGroupMeta {
  readonly key: string
  readonly options: readonly string[]
}

/** A field of a section group (the Rust `FieldMeta`, exported by `loreforge kinds-meta`). */
export interface FieldMeta {
  readonly key: string
  readonly type: FieldType
  readonly options?: readonly string[]
  readonly optionGroups?: readonly OptionGroupMeta[]
  readonly custom: boolean
  readonly max: number
  readonly defaultAudience: 'inherit' | 'dm'
}

export interface GroupMeta {
  readonly key: string
  readonly dmOnly: boolean
  readonly fields: readonly FieldMeta[]
}

export type Endpoints = 'any' | { readonly only: readonly PageKind[] }

/** A sheet field backed by relations (SPEC §5.3): no storage of its own, no audience of its own. */
export interface RelationFieldMeta {
  readonly key: string
  readonly group: string
  readonly after: string | null
  readonly kinds: readonly RelationKind[]
  readonly side: 'source' | 'target'
  readonly max: number | null
  readonly other: Endpoints
}

export interface ConditionMeta {
  readonly group: string
  readonly field: string | null
  readonly when: readonly [string, string]
  readonly equals: string
}

export interface ListFactMeta {
  readonly group: string
  readonly field: string
  readonly filter: string | null
}

export interface KindMeta {
  readonly kind: PageKind
  readonly groups: readonly GroupMeta[]
  readonly relationFields: readonly RelationFieldMeta[]
  readonly conditions: readonly ConditionMeta[]
  readonly listFacts: readonly ListFactMeta[]
  readonly allowedParents: readonly PageKind[]
  readonly allowedChildren: readonly PageKind[]
}

export type PanelGroup = 'family' | 'friendsAllies' | 'rivalsEnemies' | 'groups' | 'places' | 'other'

export interface RelationKindMeta {
  readonly kind: RelationKind
  readonly group: PanelGroup
  readonly symmetric: boolean
  readonly sources: Endpoints
  readonly targets: Endpoints
  readonly sourceMax: number | null
  readonly targetMax: number | null
  readonly targetRule: 'deity' | 'sameKind' | null
}

// The generated metadata must fit these types: a Rust change the web doesn't expect fails `tsc`.
const KINDS: readonly KindMeta[] = KIND_META.kinds
const RELATIONS: readonly RelationKindMeta[] = KIND_META.relations

export const ALL_KINDS: readonly PageKind[] = KINDS.map((meta) => meta.kind)

/** The panel groups in the order SPEC §6.1 lists them. */
export const PANEL_GROUPS: readonly PanelGroup[] = [
  'family',
  'friendsAllies',
  'rivalsEnemies',
  'groups',
  'places',
  'other',
]

export function kindMeta(kind: PageKind): KindMeta {
  const meta = KINDS.find((candidate) => candidate.kind === kind)
  if (!meta) throw new Error(`unknown page kind ${kind}`)
  return meta
}

export function relationKinds(): readonly RelationKindMeta[] {
  return RELATIONS
}

export function relationMeta(kind: RelationKind): RelationKindMeta {
  const meta = RELATIONS.find((candidate) => candidate.kind === kind)
  if (!meta) throw new Error(`unknown relation kind ${kind}`)
  return meta
}

export function allows(endpoints: Endpoints, kind: PageKind): boolean {
  return endpoints === 'any' || endpoints.only.includes(kind)
}

/** Relation kinds that may start at `from` and point at `to` (either way for symmetric ones). */
export function relationKindsBetween(from: PageKind, to: PageKind): readonly RelationKindMeta[] {
  return RELATIONS.filter((meta) => allows(meta.sources, from) && allows(meta.targets, to))
}

/** The field a condition hides a group or field behind, if any. */
export function conditionFor(kind: PageKind, group: string, field?: string): ConditionMeta | undefined {
  return kindMeta(kind).conditions.find(
    (condition) => condition.group === group && (condition.field === null || condition.field === field),
  )
}
