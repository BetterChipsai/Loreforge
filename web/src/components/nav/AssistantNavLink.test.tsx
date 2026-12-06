import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { scopeFor, type ViewerScope } from '@/api/viewer'

import { AssistantNavLink } from './AssistantNavLink'

const { GET, viewer } = vi.hoisted(() => ({ GET: vi.fn(), viewer: { scope: null as ViewerScope | null } }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET },
}))
vi.mock('@/api/viewer', async (original) => ({
  ...(await original<typeof import('@/api/viewer')>()),
  useViewerScope: () => viewer.scope,
}))

function renderLink() {
  const queryClient = new QueryClient()
  const root = createRootRoute({ component: () => <AssistantNavLink /> })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  const view = render(
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return { ...view, queryClient }
}

const available = { data: { available: true, maxMessageChars: 100 }, response: { ok: true, status: 200 } }

describe('the assistant entry in the sidebar', () => {
  beforeEach(() => {
    GET.mockReset()
    viewer.scope = scopeFor({ id: 'p1', role: 'player' }, null)
  })

  it('is hidden while the status loads', () => {
    GET.mockReturnValue(new Promise(() => undefined))
    renderLink()
    expect(screen.queryByRole('link')).toBeNull()
  })

  it('is hidden when the assistant is not set up', async () => {
    GET.mockResolvedValue({
      data: { available: false, maxMessageChars: 100 },
      response: { ok: true, status: 200 },
    })
    renderLink()
    await waitFor(() => expect(GET).toHaveBeenCalled())
    expect(screen.queryByRole('link')).toBeNull()
  })

  it('is hidden when the status cannot be read', async () => {
    GET.mockResolvedValue({
      error: { error: { code: 'unavailable', message: 'x' } },
      response: { ok: false, status: 503, headers: new Headers() },
    })
    renderLink()
    await waitFor(() => expect(GET).toHaveBeenCalled())
    expect(screen.queryByRole('link')).toBeNull()
  })

  it('shows for a player, for a DM, and for a DM viewing as a player', async () => {
    GET.mockResolvedValue(available)
    for (const scope of [
      scopeFor({ id: 'p1', role: 'player' }, null),
      scopeFor({ id: 'dm1', role: 'dm' }, null),
      scopeFor({ id: 'dm1', role: 'dm' }, 'p1'),
    ]) {
      viewer.scope = scope
      const { unmount } = renderLink()
      expect(await screen.findByRole('link', { name: 'Assistant' })).toHaveAttribute('href', '/assistant')
      unmount()
    }
  })

  it('asks again for each view', async () => {
    GET.mockResolvedValue(available)
    const { queryClient } = renderLink()
    await screen.findByRole('link', { name: 'Assistant' })
    expect(queryClient.getQueryCache().find({ queryKey: ['v', 'p1', 'assistant', 'status'] })).toBeDefined()
    expect(GET).toHaveBeenCalledWith('/api/v1/chat/status', expect.objectContaining({ headers: {} }))
  })
})
