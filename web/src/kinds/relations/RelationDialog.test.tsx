import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import type { PageView } from '@/api/content'
import type { RelationView } from '@/api/relations'
import type { User } from '@/api/users'
import { ALL_PLAYERS, DM_ONLY, playersAudience } from '@/lib/audience'

import { RelationDialog } from './RelationDialog'

const updateRelation = vi.hoisted(() => vi.fn())
vi.mock('@/api/relations', async (original) => ({
  ...(await original<typeof import('@/api/relations')>()),
  updateRelation,
}))

const alice = { id: 'a', displayName: 'Alice', active: true } as User
const bob = { id: 'b', displayName: 'Bob', active: true } as User

/** A new relation from a character all players see, to a site only Alice and Bob see. */
function renderCreate(sheet: Record<string, unknown> = {}) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  const site = { id: 's1', title: 'Waterdeep', slug: 'waterdeep', kind: 'site' as const }
  client.setQueryData(['v', 'dm', 'search', 'Wat', null], [{ ...site, universeId: 'u' }])
  client.setQueryData(['v', 'dm', 'page', 's1'], {
    ...site,
    universe: { id: 'u', name: 'U' },
    sheet: { kind: 'site' },
    dm: { effectiveAudience: playersAudience(['a', 'b']) },
  })
  const page = {
    id: 'p',
    kind: 'character',
    sheet: { kind: 'character', ...sheet },
    dm: { effectiveAudience: ALL_PLAYERS },
  } as unknown as Pick<PageView, 'id' | 'kind' | 'sheet' | 'dm'>
  render(
    <QueryClientProvider client={client}>
      <RelationDialog
        page={page}
        preset={{ kinds: ['bornIn'], direction: 'outgoing', other: { only: ['region', 'site'] } }}
        players={[alice, bob]}
        names={
          new Map([
            ['a', 'Alice'],
            ['b', 'Bob'],
          ])
        }
        onClose={() => undefined}
      />
    </QueryClientProvider>,
  )
}

/** Editing a DM-only "enemy of" from one character to another. */
function renderEdit() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  client.setQueryData(['v', 'dm', 'page', 'o'], {
    id: 'o',
    title: 'Sister Ione',
    kind: 'character',
    sheet: { kind: 'character' },
    dm: { effectiveAudience: ALL_PLAYERS },
  })
  const page = {
    id: 'p',
    kind: 'character',
    sheet: { kind: 'character' },
    dm: { effectiveAudience: ALL_PLAYERS },
  } as unknown as Pick<PageView, 'id' | 'kind' | 'sheet' | 'dm'>
  const relation = {
    id: 'r',
    kind: 'enemyOf',
    direction: 'outgoing',
    other: { id: 'o', title: 'Sister Ione', kind: 'character' },
    attitude: { towardOther: -3, fromOther: 1 },
    dm: {
      version: 4,
      audience: DM_ONLY,
      effectiveAudience: DM_ONLY,
      containerAudience: ALL_PLAYERS,
      sourcePageId: 'p',
      targetPageId: 'o',
    },
  } as unknown as RelationView
  render(
    <QueryClientProvider client={client}>
      <RelationDialog
        page={page}
        relation={relation}
        players={[alice, bob]}
        names={new Map()}
        onClose={() => undefined}
      />
    </QueryClientProvider>,
  )
}

describe('RelationDialog', () => {
  it('changes a stored relation to another kind, turned around, keeping each side’s attitude', async () => {
    const user = userEvent.setup()
    updateRelation.mockResolvedValue({})
    renderEdit()
    const dialog = await screen.findByRole('dialog', { name: 'Change the relationship' })
    const kind = within(dialog).getByRole('combobox', { name: 'Relationship' })
    expect(kind).toBeEnabled()
    expect(kind).toHaveValue('enemyOf:outgoing')
    // The other page stays a character, so places aren't offered.
    expect(within(kind).queryByRole('option', { name: 'born in' })).not.toBeInTheDocument()

    await user.selectOptions(kind, 'parentOf:incoming')
    await user.click(within(dialog).getByRole('button', { name: 'Save changes' }))
    await waitFor(() => expect(updateRelation).toHaveBeenCalled())
    expect(updateRelation).toHaveBeenCalledWith(
      'r',
      expect.objectContaining({
        version: 4,
        kind: 'parentOf',
        sourcePageId: 'o',
        attitudeForward: 1,
        attitudeBackward: -3,
      }),
    )
  })

  it('shows a new relation narrowed by both pages, and by the sheet showing it', async () => {
    const user = userEvent.setup()
    renderCreate({ quickFacts: { audience: playersAudience(['a']) } })
    const dialog = await screen.findByRole('dialog', { name: 'Add a relationship' })
    const audience = within(dialog).getByRole('group', { name: 'Who can see this relationship' })
    await user.click(within(audience).getByLabelText('All players'))
    // Before a page is picked: this page and its Quick facts (where "place of birth" shows).
    expect(within(audience).getByText(/effectively visible to alice:/i)).toBeInTheDocument()

    await user.click(within(dialog).getByLabelText('Other page'))
    await user.paste('Wat')
    await user.click(await within(dialog).findByRole('button', { name: /^Waterdeep/ }))
    expect(within(audience).getByText(/effectively visible to alice:/i)).toBeInTheDocument()
  })

  it('shows the picked page narrowing a new relation set for all players', async () => {
    const user = userEvent.setup()
    renderCreate()
    const dialog = await screen.findByRole('dialog', { name: 'Add a relationship' })
    const audience = within(dialog).getByRole('group', { name: 'Who can see this relationship' })
    await user.click(within(audience).getByLabelText('All players'))
    expect(within(audience).queryByText(/effectively visible/i)).not.toBeInTheDocument()

    await user.click(within(dialog).getByLabelText('Other page'))
    await user.paste('Wat')
    await user.click(await within(dialog).findByRole('button', { name: /^Waterdeep/ }))
    expect(within(audience).getByText(/effectively visible to alice and bob:/i)).toBeInTheDocument()
    // A note inherits the relation's effective audience.
    expect(
      within(dialog).getByRole('button', {
        name: 'Who can see “Legal status”: Everyone who can see the relationship. Effectively: Alice and Bob',
      }),
    ).toBeInTheDocument()
  })

  it('keeps focus in the page picker when a page is picked or changed', async () => {
    const user = userEvent.setup()
    renderCreate()
    const dialog = await screen.findByRole('dialog', { name: 'Add a relationship' })
    await user.click(within(dialog).getByLabelText('Other page'))
    await user.paste('Wat')
    await user.click(await within(dialog).findByRole('button', { name: /^Waterdeep/ }))
    const another = within(dialog).getByRole('button', { name: 'Choose another' })
    expect(another).toHaveFocus()

    await user.click(another)
    expect(within(dialog).getByRole('textbox', { name: 'Other page' })).toHaveFocus()
  })
})
