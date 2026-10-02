import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError } from '@/api/client'
import { contentKeys, type PageView, tagsQuery, type UpdatePageRequest } from '@/api/content'
import type { ViewerScope } from '@/api/viewer'

import { PageEditor } from './PageEditor'

const updatePage = vi.hoisted(() => vi.fn())
vi.mock('@/api/content', async (original) => ({
  ...(await original<typeof import('@/api/content')>()),
  updatePage,
}))
vi.mock('@/api/users', () => ({ usePlayers: () => ({ players: [], names: new Map() }) }))
vi.mock('@/api/assets', async (original) => ({
  ...(await original<typeof import('@/api/assets')>()),
  assetLibraryQuery: (viewer: { key: string }) => ({
    queryKey: ['v', viewer.key, 'assets'],
    queryFn: () =>
      Promise.resolve([
        { id: 'a1', filename: 'the-vale.jpg', format: 'jpeg', width: 1, height: 1, createdAt: '' },
      ]),
  }),
}))
// The body editor isn't what these tests are about (and TipTap needs a real layout engine).
vi.mock('@/editor/RichTextEditor', () => ({ RichTextEditor: () => null }))

const dmScope: ViewerScope = { key: 'dm', headers: {}, isDm: true, viewingAs: null }

function article(): PageView {
  return {
    id: 'p',
    universe: { id: 'u', name: 'U' },
    kind: 'generic',
    title: 'The Vale',
    slug: 'the-vale',
    body: null,
    dm: {
      version: 3,
      audience: { kind: 'dm' },
      effectiveAudience: { kind: 'dm' },
      universeAudience: { kind: 'allPlayers' },
      createdAt: '2026-09-01T00:00:00Z',
      updatedAt: '2026-09-01T00:00:00Z',
      secretBlocks: [],
      mentions: [],
      stillHidden: [],
      relationConflicts: [],
    },
  }
}

function renderEditor(view: PageView) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  client.setQueryData(contentKeys.page(dmScope, view.id), view)
  client.setQueryData(contentKeys.tree(dmScope, view.universe.id), [])
  client.setQueryData(tagsQuery.queryKey, [])
  const root = createRootRoute({
    component: () => <PageEditor initial={view} scope={dmScope} onReload={() => undefined} />,
  })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
}

/** The changes saved so far, after the editor's autosave has run. */
async function savedChanges(count: number) {
  await waitFor(() => expect(updatePage).toHaveBeenCalledTimes(count), { timeout: 3000 })
  return updatePage.mock.calls.map(([, change]) => change as UpdatePageRequest)
}

describe('PageEditor image', () => {
  beforeEach(() => {
    updatePage.mockReset()
    // Each save answers with the next version, as the server does.
    updatePage.mockImplementation((_id: string, change: UpdatePageRequest) => {
      const view = article()
      return Promise.resolve({ ...view, dm: { ...view.dm, version: change.version + 1 } })
    })
  })

  it('saves the chosen cover, its description and its removal with the page version', async () => {
    const user = userEvent.setup()
    renderEditor(article())
    await user.click(await screen.findByRole('button', { name: 'Choose image' }))
    await user.click(await screen.findByRole('button', { name: 'the-vale.jpg' }))
    // No description yet: none is sent, so the title is read instead.
    expect((await savedChanges(1))[0]).toEqual({ version: 3, image: { assetId: 'a1', alt: null } })

    await user.type(screen.getByRole('textbox', { name: 'Describe the image' }), 'A green valley')
    expect((await savedChanges(2))[1]).toEqual({
      version: 4,
      image: { assetId: 'a1', alt: 'A green valley' },
    })

    await user.click(screen.getByRole('button', { name: 'Remove image' }))
    expect((await savedChanges(3))[2]).toEqual({ version: 5, image: null })
    // Three real autosave delays: well past the default 5 s on a busy machine.
  }, 15_000)

  it('shows a refused description at the field', async () => {
    const user = userEvent.setup()
    updatePage.mockRejectedValue(new ApiRequestError(422, 'invalid_image', 'too long', 'image'))
    renderEditor({ ...article(), image: { assetId: 'a1', alt: 'A green valley' } })
    await user.type(await screen.findByRole('textbox', { name: 'Describe the image' }), '!')
    await savedChanges(1)
    expect(await screen.findByRole('textbox', { name: 'Describe the image' })).toHaveAccessibleDescription(
      /one line of at most 500 characters/,
    )
  })
})
