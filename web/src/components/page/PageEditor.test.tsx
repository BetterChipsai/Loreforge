import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import {
  createBrowserHistory,
  createMemoryHistory,
  createRootRoute,
  createRouter,
  RouterProvider,
  type RouterHistory,
} from '@tanstack/react-router'
import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { JSONContent } from '@tiptap/core'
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
// The body editor isn't what these tests are about (and TipTap needs a real layout engine). Its
// stand-in hands the test what the real one would use: its change callback and the upload count.
const body = vi.hoisted(() => {
  const standIn: { onChange: (doc: JSONContent) => void; countUploads: (change: number) => void } = {
    onChange: () => undefined,
    countUploads: () => undefined,
  }
  return standIn
})
vi.mock('@/editor/RichTextEditor', async () => {
  const { useContext, useLayoutEffect } = await import('react')
  const { UploadingContext } = await import('@/editor/uploading')
  return {
    RichTextEditor: ({ onChange }: { onChange: (doc: JSONContent) => void }) => {
      const countUploads = useContext(UploadingContext)
      useLayoutEffect(() => {
        body.onChange = onChange
        body.countUploads = countUploads
      })
      return null
    },
  }
})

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

function renderEditor(view: PageView, history: RouterHistory = createMemoryHistory()) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  client.setQueryData(contentKeys.page(dmScope, view.id), view)
  client.setQueryData(contentKeys.tree(dmScope, view.universe.id), [])
  client.setQueryData(tagsQuery.queryKey, [])
  const root = createRootRoute({
    component: () => <PageEditor initial={view} scope={dmScope} onReload={() => undefined} />,
  })
  const router = createRouter({ routeTree: root, history })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return router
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

describe('PageEditor uploads', () => {
  beforeEach(() => {
    updatePage.mockReset()
    updatePage.mockImplementation((_id: string, change: UpdatePageRequest) => {
      const view = article()
      return Promise.resolve({ ...view, body: change.body, dm: { ...view.dm, version: change.version + 1 } })
    })
  })

  it('waits for images still uploading, then saves them and leaves', async () => {
    const user = userEvent.setup()
    const router = renderEditor(article())
    const done = await screen.findByRole('button', { name: 'Done' })
    act(() => body.countUploads(1))
    await user.click(done)
    await new Promise((settle) => setTimeout(settle, 50))
    expect(updatePage).not.toHaveBeenCalled()
    expect(router.state.location.pathname).toBe('/')

    // The upload ends as the editor's does: the image goes in, then the count drops, both before
    // React renders again.
    const doc: JSONContent = {
      type: 'doc',
      content: [{ type: 'image', attrs: { assetId: 'a1', alt: null, caption: null, size: 'medium' } }],
    }
    await act(() => {
      body.onChange(doc)
      body.countUploads(-1)
      return Promise.resolve()
    })
    await waitFor(() => expect(router.state.location.pathname).toBe('/p/p/the-vale'))
    expect(updatePage).toHaveBeenCalledTimes(1)
    expect(updatePage).toHaveBeenCalledWith('p', { version: 3, body: doc })
  })

  it('has the browser warn before the tab closes while images upload', async () => {
    const history = createBrowserHistory()
    renderEditor(article(), history)
    await screen.findByRole('button', { name: 'Done' })
    /** Whether the browser would ask before unloading the page. */
    const warns = () => {
      const event = new Event('beforeunload', { cancelable: true })
      window.dispatchEvent(event)
      return event.defaultPrevented
    }
    expect(warns()).toBe(false)
    act(() => body.countUploads(1))
    expect(warns()).toBe(true)
    act(() => body.countUploads(-1))
    expect(warns()).toBe(false)
    history.destroy()
  })
})
