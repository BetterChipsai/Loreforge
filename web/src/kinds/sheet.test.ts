import { describe, expect, it } from 'vitest'

import { ALL_PLAYERS, DM_ONLY, playersAudience } from '@/lib/audience'

import { kindMeta, type PageKind } from './meta'
import {
  conditionMet,
  effectiveAudience,
  narrowingCondition,
  relationGate,
  sectionHasValues,
  sheetData,
  sheetRequest,
  slotOf,
  withSectionAudience,
  withSlot,
} from './sheet'

const A = playersAudience(['a'])
const AB = playersAudience(['a', 'b'])

function group(kind: PageKind, key: string) {
  const meta = kindMeta(kind).groups.find((candidate) => candidate.key === key)
  if (!meta) throw new Error(`no group ${key}`)
  return meta
}

function field(kind: PageKind, groupKey: string, key: string) {
  const meta = group(kind, groupKey).fields.find((candidate) => candidate.key === key)
  if (!meta) throw new Error(`no field ${groupKey}.${key}`)
  return meta
}

describe('sheet data', () => {
  it('drops the kind tag and adds it back for requests', () => {
    const sheet = sheetData({ kind: 'character', quickFacts: { status: { value: { key: 'alive' } } } })
    expect(sheet).toEqual({ quickFacts: { status: { value: { key: 'alive' } } } })
    expect(sheetRequest('character', sheet)).toEqual({ kind: 'character', ...sheet })
  })

  it('removes empty slots and sections, and keeps audience-only slots', () => {
    let sheet = withSlot({}, 'story', 'recap', { value: { type: 'doc', content: [{ type: 'paragraph' }] } })
    expect(sheet).toEqual({})
    sheet = withSlot(sheet, 'story', 'openThreads', { audience: A })
    expect(slotOf(sheet, 'story', 'openThreads')).toEqual({ audience: A })
    expect(sectionHasValues(sheet, group('sessionLog', 'story'))).toBe(false)
    sheet = withSlot(sheet, 'story', 'openThreads', { value: '  ' })
    expect(sheet).toEqual({})
  })

  it('sets and clears a section audience without touching its fields', () => {
    const sheet = withSlot({}, 'quickFacts', 'status', { value: { key: 'alive' } })
    const sealed = withSectionAudience(sheet, 'quickFacts', A)
    expect(sealed.quickFacts?.audience).toEqual(A)
    expect(withSectionAudience(sealed, 'quickFacts', undefined)).toEqual(sheet)
  })
})

describe('effective audience (INV-3)', () => {
  it('narrows page, section and field, and never widens', () => {
    const status = field('character', 'quickFacts', 'status')
    let sheet = withSectionAudience({}, 'quickFacts', AB)
    sheet = withSlot(sheet, 'quickFacts', 'status', { value: { key: 'alive' }, audience: ALL_PLAYERS })
    expect(effectiveAudience('character', sheet, ALL_PLAYERS, 'quickFacts', status)).toEqual(AB)
    expect(effectiveAudience('character', sheet, A, 'quickFacts', status)).toEqual(A)
    expect(effectiveAudience('character', sheet, DM_ONLY, 'quickFacts', status)).toEqual(DM_ONLY)
  })

  it('treats DM-default fields as DM-only until an audience is set (ADR-076)', () => {
    const threads = field('sessionLog', 'story', 'openThreads')
    const sheet = withSlot({}, 'story', 'openThreads', { value: 'the cult' })
    expect(effectiveAudience('sessionLog', sheet, ALL_PLAYERS, 'story', threads)).toEqual(DM_ONLY)
    const shared = withSlot(sheet, 'story', 'openThreads', { value: 'the cult', audience: A })
    expect(effectiveAudience('sessionLog', shared, ALL_PLAYERS, 'story', threads)).toEqual(A)
  })

  it('keeps the DM group DM-only whatever is stored', () => {
    const sheet = withSectionAudience({}, 'dm', ALL_PLAYERS)
    expect(effectiveAudience('character', sheet, ALL_PLAYERS, 'dm')).toEqual(DM_ONLY)
  })

  it('opens Divine only for deities, narrowed by the type field (ADR-077)', () => {
    let sheet = withSlot({}, 'quickFacts', 'characterType', { value: { key: 'npc' } })
    sheet = withSlot(sheet, 'divine', 'divineDomains', { value: 'storms' })
    expect(conditionMet('character', sheet, 'divine')).toBe(false)
    expect(effectiveAudience('character', sheet, ALL_PLAYERS, 'divine')).toEqual(DM_ONLY)

    sheet = withSlot(sheet, 'quickFacts', 'characterType', { value: { key: 'deity' }, audience: A })
    expect(conditionMet('character', sheet, 'divine')).toBe(true)
    expect(effectiveAudience('character', sheet, ALL_PLAYERS, 'divine')).toEqual(A)

    // A value of the DM's own that merely reads "deity" doesn't open it.
    sheet = withSlot(sheet, 'quickFacts', 'characterType', { value: { other: 'deity' } })
    expect(conditionMet('character', sheet, 'divine')).toBe(false)
  })
})

describe('narrowing conditions', () => {
  const deity = (audience?: typeof A) =>
    withSlot({}, 'quickFacts', 'characterType', {
      value: { key: 'deity' },
      ...(audience ? { audience } : {}),
    })

  it('names the deciding field when it, not the slot, keeps a met condition narrow', () => {
    // A secret god: the type is DM-only, so Divine is DM-only although it inherits.
    const sheet = withSlot(deity(DM_ONLY), 'divine', 'divineDomains', { value: 'storms' })
    expect(effectiveAudience('character', sheet, ALL_PLAYERS, 'divine')).toEqual(DM_ONLY)
    expect(narrowingCondition('character', sheet, ALL_PLAYERS, 'divine')?.when).toEqual([
      'quickFacts',
      'characterType',
    ])
    // Its fields are narrowed with the section, so the section explains it, not each field.
    const domains = field('character', 'divine', 'divineDomains')
    expect(narrowingCondition('character', sheet, ALL_PLAYERS, 'divine', domains)).toBeUndefined()
  })

  it('names nothing while the condition is unmet, or when the slot’s own audience narrows as much', () => {
    expect(narrowingCondition('character', deity(), ALL_PLAYERS, 'divine')).toBeUndefined()
    const npc = withSlot({}, 'quickFacts', 'characterType', { value: { key: 'npc' } })
    expect(narrowingCondition('character', npc, ALL_PLAYERS, 'divine')).toBeUndefined()
    const sealed = withSectionAudience(deity(A), 'divine', A)
    expect(narrowingCondition('character', sealed, ALL_PLAYERS, 'divine')).toBeUndefined()
  })

  it('explains a field-level condition on its field (a player character’s account)', () => {
    const account = field('character', 'quickFacts', 'playerAccount')
    let sheet = withSlot({}, 'quickFacts', 'characterType', {
      value: { key: 'playerCharacter' },
      audience: A,
    })
    sheet = withSlot(sheet, 'quickFacts', 'playerAccount', { value: 'a' })
    expect(effectiveAudience('character', sheet, ALL_PLAYERS, 'quickFacts', account)).toEqual(A)
    expect(narrowingCondition('character', sheet, ALL_PLAYERS, 'quickFacts', account)?.field).toBe(
      'playerAccount',
    )
  })
})

describe('relation gates (ADR-023)', () => {
  it('gates a kind by the sections of the fields that show it, at their side', () => {
    const sheet = withSectionAudience({}, 'quickFacts', A)
    expect(relationGate('character', sheet, 'bornIn', 'source')).toEqual(A)
    expect(relationGate('character', sheet, 'bornIn', 'target')).toBeUndefined()
    // No field shows "parent of", and an open section narrows nothing.
    expect(relationGate('character', sheet, 'parentOf', 'source')).toBeUndefined()
    expect(relationGate('character', {}, 'bornIn', 'source')).toBeUndefined()
  })

  it('gates a symmetric kind at both ends, and a conditioned section by its condition', () => {
    const region = withSectionAudience({}, 'quickFacts', AB)
    expect(relationGate('region', region, 'borders', 'source')).toEqual(AB)
    expect(relationGate('region', region, 'borders', 'target')).toEqual(AB)
    // Worshippers show in Divine, which is DM-only until the character is a deity.
    expect(relationGate('character', {}, 'worships', 'target')).toEqual(DM_ONLY)
    const god = withSlot({}, 'quickFacts', 'characterType', { value: { key: 'deity' }, audience: A })
    expect(relationGate('character', god, 'worships', 'target')).toEqual(A)
  })
})
