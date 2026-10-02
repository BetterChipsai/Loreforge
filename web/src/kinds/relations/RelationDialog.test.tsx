import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'

import type { PageView } from '@/api/content'
import type { User } from '@/api/users'
import { ALL_PLAYERS, playersAudience } from '@/lib/audience'

import { RelationDialog } from './RelationDialog'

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

describe('RelationDialog', () => {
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
