import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { ALL_PLAYERS } from '@/lib/audience'

import { kindMeta } from '../meta'
import type { SheetData } from '../sheet'
import { SheetEditor } from '../SheetEditor'
import { site, sitePrimaryGroups } from '.'

function typed(value: unknown): SheetData {
  return { quickFacts: { siteType: { value } } }
}

function siteTypeField() {
  const field = kindMeta('site')
    .groups.find((group) => group.key === 'quickFacts')
    ?.fields.find((candidate) => candidate.key === 'siteType')
  if (!field?.optionGroups) throw new Error('site type has no option groups')
  return field
}

describe('site primary groups (SPEC §6.3)', () => {
  it('shows every group until a curated type is chosen', () => {
    expect(sitePrimaryGroups({})).toBeUndefined()
    expect(sitePrimaryGroups({ quickFacts: { siteType: { audience: ALL_PLAYERS } } })).toBeUndefined()
    expect(sitePrimaryGroups(typed({ other: 'a floating isle' }))).toBeUndefined()
    expect(sitePrimaryGroups(typed({ key: 'noSuchType' }))).toBeUndefined()
  })

  it("opens the type group's own prompts beside quick facts and the general ones", () => {
    expect(sitePrimaryGroups(typed({ key: 'village' }))).toEqual(['quickFacts', 'common', 'settlement'])
    expect(sitePrimaryGroups(typed({ key: 'tavern' }))).toEqual(['quickFacts', 'common', 'structure'])
    expect(sitePrimaryGroups(typed({ key: 'otherStructure' }))).toEqual(['quickFacts', 'common', 'structure'])
    expect(sitePrimaryGroups(typed({ key: 'dungeon' }))).toEqual(['quickFacts', 'common', 'adventureSite'])
    expect(sitePrimaryGroups(typed({ key: 'naturalLandmark' }))).toEqual(['quickFacts', 'common'])
    expect(sitePrimaryGroups(typed({ key: 'otherLandmark' }))).toEqual(['quickFacts', 'common'])
  })

  it('follows the metadata for every site type', () => {
    const groups = kindMeta('site').groups.map((group) => group.key)
    for (const optionGroup of siteTypeField().optionGroups ?? []) {
      const expected = [
        'quickFacts',
        'common',
        ...(groups.includes(optionGroup.key) ? [optionGroup.key] : []),
      ]
      for (const option of optionGroup.options)
        expect(sitePrimaryGroups(typed({ key: option })), option).toEqual(expected)
    }
    // Every option group but landmarks has a section group of its own.
    expect(groups).toEqual(expect.arrayContaining(['settlement', 'structure', 'adventureSite']))
    expect(groups).not.toContain('landmark')
  })

  it('is what the registered module uses, with quick facts as the infobox', () => {
    expect(site.primaryGroups).toBe(sitePrimaryGroups)
    expect(site.infobox).toBe(kindMeta('site').groups[0]?.key)
  })
})

function renderEditor(sheet: SheetData) {
  render(
    <QueryClientProvider client={new QueryClient()}>
      <SheetEditor
        kind="site"
        sheet={sheet}
        onChange={() => {}}
        pageEffective={ALL_PLAYERS}
        players={[]}
        names={new Map()}
        env={{ players: [], names: new Map(), pageEffective: undefined, mentionStatus: new Map() }}
        onQuickCreate={() => Promise.reject(new Error('not in this test'))}
        livePage={undefined}
      />
    </QueryClientProvider>,
  )
  return within(screen.getByRole('tablist'))
    .getAllByRole('tab')
    .map((tab) => tab.textContent)
}

describe('site editor tabs', () => {
  it('shows every group as a tab while no type is chosen', () => {
    expect(renderEditor({})).toEqual([
      'Quick facts',
      'General',
      'Settlement',
      'Structure',
      'Adventure site',
      'DM',
    ])
  })

  it('moves the other type groups under "More prompts" and keeps the DM group', () => {
    expect(renderEditor(typed({ key: 'village' }))).toEqual([
      'Quick facts',
      'General',
      'Settlement',
      'DM',
      'More prompts',
    ])
  })
})
