import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { describe, expect, it } from 'vitest'

import { ALL_PLAYERS } from '@/lib/audience'

import { kindMeta, type PageKind } from './meta'
import type { SheetData } from './sheet'
import { SheetEditor } from './SheetEditor'

const env = {
  players: [],
  names: new Map<string, string>(),
  pageEffective: undefined,
  mentionStatus: new Map(),
}

function renderEditor(kind: PageKind, initial: SheetData = {}) {
  const saved: SheetData[] = []
  function Harness() {
    const [sheet, setSheet] = useState(initial)
    return (
      <SheetEditor
        kind={kind}
        sheet={sheet}
        onChange={(next) => {
          saved.push(next)
          setSheet(next)
        }}
        pageEffective={ALL_PLAYERS}
        players={[]}
        names={new Map()}
        env={env}
        onQuickCreate={() => Promise.reject(new Error('not in this test'))}
        livePage={undefined}
      />
    )
  }
  render(
    <QueryClientProvider client={new QueryClient()}>
      <Harness />
    </QueryClientProvider>,
  )
  return saved
}

describe('SheetEditor', () => {
  it('shows one tab per section group, with only the open one mounted', async () => {
    const user = userEvent.setup()
    renderEditor('character')
    const tabs = within(screen.getByRole('tablist')).getAllByRole('tab')
    const labels = tabs.map((tab) => tab.textContent)
    // One tab per group in metadata order: quick facts first, the DM group last.
    expect(labels).toHaveLength(kindMeta('character').groups.length)
    expect(labels[0]).toBe('Quick facts')
    expect(labels).toContain('Divine')
    expect(labels.at(-1)).toBe('DM')
    expect(tabs[0]).toHaveAttribute('aria-selected', 'true')
    expect(screen.getAllByRole('tabpanel')).toHaveLength(1)

    await user.click(screen.getByRole('tab', { name: 'DM' }))
    const panel = screen.getByRole('tabpanel')
    expect(within(panel).getByText('Only DMs ever see this section.')).toBeInTheDocument()
    // The DM group has no audience controls: it is DM-only, always (INV-6).
    expect(within(panel).queryByRole('button', { name: /who can see/i })).not.toBeInTheDocument()
  })

  it('explains that Divine stays hidden from players until the character is a deity', async () => {
    const user = userEvent.setup()
    renderEditor('character')
    await user.click(screen.getByRole('tab', { name: 'Divine' }))
    expect(screen.getByText(/players see this only while type is “deity”/i)).toBeInTheDocument()

    await user.click(screen.getByRole('tab', { name: 'Quick facts' }))
    await user.selectOptions(screen.getByRole('combobox', { name: 'Type' }), 'Deity')
    await user.click(screen.getByRole('tab', { name: 'Divine' }))
    expect(screen.queryByText(/players see this only while/i)).not.toBeInTheDocument()
  })

  it('writes field values into their group; fields inherit the section audience by default', async () => {
    const user = userEvent.setup()
    const saved = renderEditor('character')
    await user.selectOptions(screen.getByRole('combobox', { name: 'Status' }), 'Missing')
    expect(saved.at(-1)).toEqual({ quickFacts: { status: { value: { key: 'missing' } } } })
    expect(
      screen.getByRole('button', { name: 'Who can see Status: Everyone who can see the section' }),
    ).toBeVisible()
  })

  it('explains a closed field condition next to the field (a player character’s account)', async () => {
    const user = userEvent.setup()
    renderEditor('character')
    expect(screen.getByText(/players see this only while type is “player character”/i)).toBeInTheDocument()
    await user.selectOptions(screen.getByRole('combobox', { name: 'Type' }), 'Player character')
    expect(
      screen.queryByText(/players see this only while type is “player character”/i),
    ).not.toBeInTheDocument()
  })

  it('offers no "same as section" for fields that default to DM only (ADR-076)', async () => {
    const user = userEvent.setup()
    renderEditor('sessionLog')
    await user.click(screen.getByRole('tab', { name: 'What happened' }))
    expect(screen.getByRole('button', { name: 'Who can see Open threads: DM only' })).toBeVisible()
  })
})
