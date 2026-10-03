import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'

import type { Audience, PageView } from '@/api/content'
import type { RelationView } from '@/api/relations'
import type { User } from '@/api/users'
import { ALL_PLAYERS, DM_ONLY, intersectAudience, playersAudience } from '@/lib/audience'

import { RelationsPanel } from './RelationsPanel'

const deleteRelation = vi.hoisted(() => vi.fn())
vi.mock('@/api/relations', async (original) => ({
  ...(await original<typeof import('@/api/relations')>()),
  deleteRelation,
}))

function renderInRouter(ui: ReactNode) {
  const root = createRootRoute({ component: () => ui })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
}

/** What DMs get about a relation: its own audience and what its pages leave of any audience. */
function dmView(audience: Audience, container: Audience): NonNullable<RelationView['dm']> {
  return {
    version: 1,
    audience,
    effectiveAudience: intersectAudience(audience, container),
    containerAudience: container,
    sourcePageId: 'p',
    targetPageId: 'other',
  }
}

function dmPage(relations: RelationView[]): PageView {
  return {
    ...page(relations),
    dm: { effectiveAudience: ALL_PLAYERS, relationConflicts: [] } as unknown as PageView['dm'],
  }
}

function relation(
  id: string,
  kind: RelationView['kind'],
  direction: RelationView['direction'],
  extra: Partial<RelationView> = {},
): RelationView {
  return {
    id,
    kind,
    direction,
    other: { id: `page-${id}`, title: id, slug: id, kind: 'character' },
    ...extra,
  }
}

function page(relations: RelationView[]): PageView {
  return {
    id: 'p',
    universe: { id: 'u', name: 'U' },
    kind: 'character',
    title: 'Hero',
    slug: 'hero',
    relations,
  }
}

describe('RelationsPanel', () => {
  it('groups relations as SPEC §6.1 orders them, each read from this page', async () => {
    renderInRouter(
      <RelationsPanel
        isDm={false}
        page={page([
          relation('Waterdeep', 'bornIn', 'outgoing'),
          relation('Mirt', 'enemyOf', 'incoming', { attitude: { towardOther: -3 } }),
          relation('Laeral', 'parentOf', 'incoming', { descriptor: 'mother' }),
        ])}
        players={[]}
        names={new Map()}
      />,
    )
    const section = await screen.findByRole('region', { name: 'Relationships' })
    const headings = within(section)
      .getAllByRole('heading', { level: 3 })
      .map((heading) => heading.textContent)
    expect(headings).toEqual(['Family', 'Rivals & enemies', 'Places'])
    expect(within(section).getByText('child of')).toBeInTheDocument()
    expect(within(section).getByRole('link', { name: 'Laeral' })).toHaveAttribute(
      'href',
      '/p/page-Laeral/Laeral',
    )
    expect(within(section).getByText(/mother/)).toBeInTheDocument()
    expect(within(section).getByRole('img', { name: 'Toward: -3 (from −3 to +3)' })).toBeInTheDocument()
    // Players get no edit tools.
    expect(within(section).queryByRole('button')).not.toBeInTheDocument()
  })

  it('shows a symmetric relation’s kind when changing it from its target page', async () => {
    const user = userEvent.setup()
    // Stored Arya → Bran; seen from Bran it is "incoming", but reads "sibling of" both ways.
    renderInRouter(
      <RelationsPanel
        isDm
        page={dmPage([relation('Arya', 'siblingOf', 'incoming', { dm: dmView(DM_ONLY, ALL_PLAYERS) })])}
        players={[]}
        names={new Map()}
      />,
    )
    await user.click(await screen.findByRole('button', { name: 'Change' }))
    const dialog = await screen.findByRole('dialog', { name: 'Change the relationship' })
    const kind = within(dialog).getByRole('combobox', { name: 'Relationship' })
    expect(kind).toHaveDisplayValue('sibling of')
    // A stored relation can take another kind; its pages stay.
    expect(kind).toBeEnabled()
    expect(within(dialog).queryByRole('textbox', { name: 'Other page' })).not.toBeInTheDocument()
  })

  it('shows how the pages narrow the audience being chosen, not the stored one', async () => {
    const user = userEvent.setup()
    const alice = { id: 'a', displayName: 'Alice', active: true } as User
    // Stored DM-only between two pages all players see.
    renderInRouter(
      <RelationsPanel
        isDm
        page={dmPage([
          relation('Open', 'friendOf', 'outgoing', { dm: dmView(DM_ONLY, ALL_PLAYERS) }),
          relation('Narrow', 'enemyOf', 'outgoing', { dm: dmView(ALL_PLAYERS, playersAudience(['a'])) }),
        ])}
        players={[alice]}
        names={new Map([['a', 'Alice']])}
      />,
    )
    const [open, narrow] = await screen.findAllByRole('button', { name: 'Change' })
    if (!open || !narrow) throw new Error('two relations expected')

    await user.click(open)
    let dialog = await screen.findByRole('dialog', { name: 'Change the relationship' })
    let audience = within(dialog).getByRole('group', { name: 'Who can see this relationship' })
    await user.click(within(audience).getByLabelText('All players'))
    expect(within(audience).queryByText(/effectively visible/i)).not.toBeInTheDocument()
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    await waitFor(() => expect(dialog).not.toBeInTheDocument())

    // Stored for all players, but one page is only Alice's: choosing "DM only" is just that.
    await user.click(narrow)
    dialog = await screen.findByRole('dialog', { name: 'Change the relationship' })
    audience = within(dialog).getByRole('group', { name: 'Who can see this relationship' })
    expect(within(audience).getByText(/effectively visible to alice/i)).toBeInTheDocument()
    // A note that inherits is narrowed with the relation and its pages.
    expect(
      within(dialog).getByRole('button', {
        name: 'Who can see “Why they are connected”: Everyone who can see the relationship. Effectively: Alice',
      }),
    ).toBeInTheDocument()
    await user.click(within(audience).getByLabelText('DM only'))
    expect(within(audience).queryByText(/effectively visible/i)).not.toBeInTheDocument()
  })

  it('returns focus to Delete when cancelled, and to the heading once deleted', async () => {
    const user = userEvent.setup()
    deleteRelation.mockResolvedValue(undefined)
    renderInRouter(
      <RelationsPanel
        isDm
        page={dmPage([relation('Mirt', 'enemyOf', 'outgoing', { dm: dmView(DM_ONLY, ALL_PLAYERS) })])}
        players={[]}
        names={new Map()}
      />,
    )
    const remove = await screen.findByRole('button', { name: 'Delete' })
    await user.click(remove)
    let dialog = await screen.findByRole('dialog', { name: 'Delete “enemy of Mirt”?' })
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    await waitFor(() => expect(remove).toHaveFocus())

    await user.click(remove)
    dialog = await screen.findByRole('dialog', { name: 'Delete “enemy of Mirt”?' })
    await user.click(within(dialog).getByRole('button', { name: 'Delete' }))
    expect(deleteRelation).toHaveBeenCalledWith('Mirt')
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Relationships' })).toHaveFocus())
  })

  it('gives no DM tools while viewing as a player, even to data that carries a dm block', async () => {
    // A DM's reply under a player's key (view as player) must not bring the DM's tools along.
    const view = dmPage([relation('Mirt', 'enemyOf', 'outgoing', { dm: dmView(DM_ONLY, ALL_PLAYERS) })])
    renderInRouter(
      <RelationsPanel
        isDm={false}
        page={{ ...view, dm: { ...view.dm, relationConflicts: ['Mirt'] } as PageView['dm'] }}
        players={[]}
        names={new Map()}
      />,
    )
    const section = await screen.findByRole('region', { name: 'Relationships' })
    expect(within(section).getByRole('link', { name: 'Mirt' })).toBeInTheDocument()
    expect(within(section).queryByRole('button')).not.toBeInTheDocument()
    expect(within(section).queryByText(/DM only/)).not.toBeInTheDocument()
    expect(within(section).queryByText(/over its limit/i)).not.toBeInTheDocument()
  })

  it('shows nothing to players when they can see no relation', async () => {
    renderInRouter(
      <>
        <p>page body</p>
        <RelationsPanel isDm={false} page={page([])} players={[]} names={new Map()} />
      </>,
    )
    await screen.findByText('page body')
    expect(screen.queryByRole('region', { name: 'Relationships' })).not.toBeInTheDocument()
  })
})
