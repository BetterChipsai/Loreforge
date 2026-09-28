import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, within } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it } from 'vitest'

import type { PageView } from '@/api/content'
import type { RelationView } from '@/api/relations'

import { RelationsPanel } from './RelationsPanel'

function renderInRouter(ui: ReactNode) {
  const root = createRootRoute({ component: () => ui })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  render(
    <QueryClientProvider client={new QueryClient()}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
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

  it('shows nothing to players when they can see no relation', async () => {
    renderInRouter(
      <>
        <p>page body</p>
        <RelationsPanel page={page([])} players={[]} names={new Map()} />
      </>,
    )
    await screen.findByText('page body')
    expect(screen.queryByRole('region', { name: 'Relationships' })).not.toBeInTheDocument()
  })
})
