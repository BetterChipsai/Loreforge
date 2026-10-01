import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { contentKeys, type PageView, type TreeNode } from '@/api/content'
import type { ViewerScope } from '@/api/viewer'

import { PageDisplay } from './PageDisplay'

const updatePage = vi.hoisted(() => vi.fn())
vi.mock('@/api/content', async (original) => ({
  ...(await original<typeof import('@/api/content')>()),
  updatePage,
}))
vi.mock('@/api/users', () => ({ usePlayers: () => ({ players: [], names: new Map() }) }))

const dmScope: ViewerScope = { key: 'dm', headers: {}, isDm: true, viewingAs: null }
const A = { kind: 'players', players: ['a'] } as const

/** A secret block for player A, with the same id in the body and in a sheet field. */
function block(text: string) {
  return {
    type: 'secretBlock',
    attrs: { id: 'blk', audience: A, label: null },
    content: [{ type: 'paragraph', content: [{ type: 'text', text }] }],
  }
}

function page(): PageView {
  return {
    id: 'p',
    universe: { id: 'u', name: 'U' },
    kind: 'character',
    title: 'Harrow',
    slug: 'harrow',
    body: { type: 'doc', content: [block('in the body')] },
    sheet: {
      kind: 'character',
      mindHistory: { personalHistory: { value: { type: 'doc', content: [block('in the sheet')] } } },
    } as unknown as PageView['sheet'],
    dm: {
      version: 7,
      audience: { kind: 'allPlayers' },
      effectiveAudience: { kind: 'allPlayers' },
      universeAudience: { kind: 'allPlayers' },
      createdAt: '2026-09-01T00:00:00Z',
      updatedAt: '2026-09-01T00:00:00Z',
      secretBlocks: [
        { id: 'blk', effectiveAudience: A },
        { id: 'blk', slot: { group: 'mindHistory', field: 'personalHistory' }, effectiveAudience: A },
      ],
      mentions: [],
      stillHidden: [],
      relationConflicts: [],
    } as unknown as PageView['dm'],
  }
}

function renderPage(view: PageView, tree?: TreeNode[]) {
  const root = createRootRoute({ component: () => <PageDisplay page={view} scope={dmScope} /> })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  const client = new QueryClient()
  if (tree) client.setQueryData(contentKeys.tree(dmScope, view.universe.id), tree)
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
}

describe('PageDisplay reveals', () => {
  beforeEach(() => {
    updatePage.mockReset()
    updatePage.mockResolvedValue(page())
  })

  it('reveals a secret block inside a sheet field in that field, not in the body', async () => {
    const user = userEvent.setup()
    renderPage(page())
    const sealed = (await screen.findByText('in the sheet')).closest('.seal')
    if (!(sealed instanceof HTMLElement)) throw new Error('the sheet block is not sealed')
    await user.click(within(sealed).getByRole('button', { name: 'Reveal to all players' }))

    expect(updatePage).toHaveBeenCalledTimes(1)
    const [, change] = updatePage.mock.calls[0] as [string, Record<string, unknown>]
    expect(change.body).toBeUndefined()
    const sheet = change.sheet as {
      mindHistory: { personalHistory: { value: { content: { attrs: unknown }[] } } }
    }
    expect(sheet.mindHistory.personalHistory.value.content[0]?.attrs).toMatchObject({
      id: 'blk',
      audience: { kind: 'allPlayers' },
    })
  })

  it('shows a region its whole subtree of places, each under its nearest visible ancestor', async () => {
    const region: PageView = {
      ...page(),
      kind: 'region',
      title: 'Sword Coast',
      sheet: { kind: 'region' } as unknown as PageView['sheet'],
      body: null,
      children: [{ id: 'r2', title: 'Waterdeep', slug: 'waterdeep', kind: 'region' }],
    }
    renderPage(region, [
      { id: 'p', title: 'Sword Coast', slug: 'sword-coast', kind: 'region' },
      { id: 'r2', title: 'Waterdeep', slug: 'waterdeep', kind: 'region', parentId: 'p' },
      { id: 's1', title: 'Yawning Portal', slug: 'yawning-portal', kind: 'site', parentId: 'r2' },
    ])
    const list = await screen.findByRole('region', { name: 'Sub-regions and sites' })
    expect(within(list).getByRole('link', { name: 'Waterdeep' })).toBeInTheDocument()
    expect(await within(list).findByRole('link', { name: 'Yawning Portal' })).toBeInTheDocument()
  })

  it('flags relations that a restore left over their limit (ADR-024)', async () => {
    const other = (id: string, title: string) => ({ id, title, slug: id, kind: 'site' as const })
    const relation = (id: string, to: ReturnType<typeof other>) => ({
      id,
      kind: 'bornIn' as const,
      direction: 'outgoing' as const,
      other: to,
      dm: {
        version: 1,
        audience: { kind: 'allPlayers' as const },
        effectiveAudience: { kind: 'allPlayers' as const },
        sourcePageId: 'p',
        targetPageId: to.id,
      },
    })
    const view = page()
    renderPage({
      ...view,
      relations: [relation('r1', other('s1', 'Waterdeep')), relation('r2', other('s2', 'Neverwinter'))],
      dm: { ...view.dm, relationConflicts: ['r1', 'r2'] } as PageView['dm'],
    })
    expect(await screen.findByText('2 relationships are over their limit')).toBeInTheDocument()
    expect(screen.getAllByText(/over its limit since a restore/i)).toHaveLength(2)
  })
})
