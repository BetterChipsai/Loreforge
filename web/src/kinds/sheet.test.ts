import { describe, expect, it } from 'vitest'

import { ALL_PLAYERS, DM_ONLY, playersAudience } from '@/lib/audience'

import { kindMeta, type PageKind } from './meta'
import {
  conditionMet,
  effectiveAudience,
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
