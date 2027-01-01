import '@/i18n'
import './i18n'

import type { UseQueryResult } from '@tanstack/react-query'
import { QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import type { ReactNode } from 'react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError, type RagStatus } from './api/client'
import RagPage from './RagPage'
import { StatusCard } from './StatusCard'
import { entity, fail, ok, renderWithClient, status, suggestionTurn } from './testing'

const { GET, POST, chatStatus } = vi.hoisted(() => ({
  GET: vi.fn(),
  POST: vi.fn(),
  chatStatus: vi.fn(),
}))
vi.mock('@/api/assistant', () => ({
  chatStatusQuery: () => ({
    queryKey: ['chat-status'],
    queryFn: () => chatStatus() as Promise<unknown>,
    retry: false,
  }),
}))
vi.mock('./api/fetch', () => ({ ragFetch: { GET, POST, DELETE: vi.fn() } }))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))
vi.mock('@tanstack/react-router', () => ({
  Link: ({ to, children, className }: { to: string; children: ReactNode; className?: string }) => (
    <a href={to} className={className}>
      {children}
    </a>
  ),
}))

const MODULE = '/api/v1/admin/modules/sourcebooks'
const on = { enabled: true, configured: true }

function card(result: Partial<UseQueryResult<RagStatus>>) {
  render(<StatusCard status={{ isError: false, ...result } as UseQueryResult<RagStatus>} />)
}

describe('the status card', () => {
  it('waits for the status', () => {
    card({ data: undefined })
    expect(screen.getByRole('status')).toHaveTextContent('Checking the library…')
  })

  it('says when the module isn’t set up', () => {
    card({
      data: { ...status, configured: false, reachable: false, ready: false, stats: null, maxUploadMb: 0 },
    })
    expect(screen.getByRole('status')).toHaveTextContent('Sourcebooks isn’t set up on this server.')
  })

  it('says when the service can’t be reached', () => {
    card({ data: { ...status, reachable: false, ready: false, stats: null } })
    expect(screen.getByRole('alert')).toHaveTextContent('The Sourcebooks service can’t be reached.')
  })

  it('says when the index is still loading', () => {
    card({ data: { ...status, ready: false, stats: null } })
    expect(screen.getByRole('status')).toHaveTextContent('The library is still loading.')
  })

  it('says that it waits for its update when it doesn’t fit this Loreforge', () => {
    card({ data: { ...status, ready: false, outdated: true, stats: null } })
    expect(screen.getByRole('status')).toHaveTextContent('Sourcebooks is waiting for its own update.')
  })

  it('shows what a ready library holds', () => {
    card({ data: status })
    const ready = screen.getByRole('region', { name: 'Library status' })
    expect(ready).toHaveTextContent('The library is ready.')
    expect(ready).toHaveTextContent('5 entries · 2 books · 24 passages')
    expect(ready).toHaveTextContent('Model: inkling-2-mini:26b-a5b · Service version 0.1.0')
    expect(ready).not.toHaveTextContent('language model')
  })

  it('says when answers come without the language model', () => {
    card({ data: { ...status, llm: { enabled: true, model: 'inkling', available: false } } })
    expect(screen.getByText(/Answers come straight from the books, without the model\./)).toBeInTheDocument()
  })

  it('says when its model server doesn’t have the Assistant’s model yet', () => {
    card({
      data: {
        ...status,
        llm: { enabled: true, model: 'gemma4:12b-it-q4_K_M', available: true, modelReady: false },
      },
    })
    expect(
      screen.getByText(/model server doesn’t have gemma4:12b-it-q4_K_M, the Assistant’s model, yet\./),
    ).toBeInTheDocument()
    expect(screen.getByText(/installs Sourcebooks again under Game master → Modules/)).toBeInTheDocument()
  })

  it('says when there is no language model at all', () => {
    card({ data: { ...status, llm: { enabled: false, available: false } } })
    expect(
      screen.getByText('No language model is set up. Answers come straight from the books.'),
    ).toBeInTheDocument()
  })

  it('says when books are being read', () => {
    card({ data: { ...status, ingest: { running: '3f2a9c1b7d4e', queued: 2 } } })
    expect(screen.getByText('Reading a book right now.')).toBeInTheDocument()
    expect(screen.getByText('2 more books are waiting to be read.')).toBeInTheDocument()
  })

  it('says when the status can’t be loaded', () => {
    card({ isError: true, error: new ApiRequestError(0, 'network', 'down') })
    expect(screen.getByRole('alert')).toHaveTextContent('The library’s status couldn’t be loaded.')
  })
})

describe('the Sourcebooks page', () => {
  beforeEach(() => {
    // The tab remembers the conversation: each test starts without one.
    sessionStorage.clear()
    GET.mockReset()
    POST.mockReset()
    // The Assistant isn't set up unless a test says so: the Ask tab stays.
    chatStatus.mockReset()
    chatStatus.mockResolvedValue({ available: false })
  })

  it('says when the module is switched off, and asks nothing else', async () => {
    GET.mockImplementation((path: string) =>
      Promise.resolve(path === MODULE ? ok({ enabled: false, configured: true }) : fail(404, 'not_found')),
    )
    renderWithClient(<RagPage />)
    expect(await screen.findByText('Sourcebooks is switched off')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Open modules' })).toHaveAttribute('href', '/admin/modules')
    expect(screen.queryByRole('tablist')).not.toBeInTheDocument()
    expect(GET).toHaveBeenCalledTimes(1)
    expect(GET).toHaveBeenCalledWith(MODULE)
    expect(chatStatus).not.toHaveBeenCalled()
  })

  it('has no tabs while the service waits for its update', async () => {
    GET.mockImplementation((path: string) =>
      Promise.resolve(
        path === MODULE ? ok(on) : ok({ ...status, ready: false, outdated: true, stats: null }),
      ),
    )
    renderWithClient(<RagPage />)
    expect(await screen.findByText(/waiting for its own update/)).toBeInTheDocument()
    expect(screen.queryByRole('tablist')).not.toBeInTheDocument()
  })

  it('shows the tabs only when the service can be used', async () => {
    GET.mockImplementation((path: string) =>
      Promise.resolve(
        path === MODULE
          ? ok({ enabled: true, configured: false })
          : ok({ ...status, configured: false, reachable: false, ready: false, stats: null }),
      ),
    )
    renderWithClient(<RagPage />)
    expect(await screen.findByText(/isn’t set up on this server/)).toBeInTheDocument()
    expect(screen.getByRole('heading', { level: 1, name: 'Sourcebooks' })).toBeInTheDocument()
    expect(screen.queryByRole('tablist')).not.toBeInTheDocument()
    expect(chatStatus).not.toHaveBeenCalled()
  })

  it('switches tabs, keeping the conversation; View entry opens Look up', async () => {
    GET.mockImplementation((path: string) => {
      if (path === MODULE) return Promise.resolve(ok(on))
      if (path === '/api/v1/rag/status') return Promise.resolve(ok(status))
      if (path === '/api/v1/rag/entities/{id}') return Promise.resolve(ok(entity))
      if (path === '/api/v1/rag/jobs') return Promise.resolve(ok([]))
      return Promise.resolve(fail(404, 'not_found'))
    })
    POST.mockResolvedValue(ok(suggestionTurn))
    const user = userEvent.setup()
    renderWithClient(<RagPage />)
    const tabs = await screen.findByRole('tablist', { name: 'Sourcebooks' })
    expect(
      within(tabs)
        .getAllByRole('tab')
        .map((tab) => tab.textContent),
    ).toEqual(['Ask', 'Look up', 'Library'])

    await user.type(screen.getByRole('textbox', { name: 'Your question' }), 'suggest an ambush{Enter}')
    await screen.findByRole('list', { name: 'Suggestions' })
    await user.click(within(tabs).getByRole('tab', { name: 'Library' }))
    expect(await screen.findByText('No books added yet.')).toBeVisible()
    await user.click(within(tabs).getByRole('tab', { name: 'Ask' }))
    expect(screen.getByText('suggest an ambush')).toBeVisible()

    const wyrmling = screen.getByRole('article', { name: 'Ash Wyrmling' })
    await user.click(within(wyrmling).getByRole('button', { name: 'View entry' }))
    expect(within(tabs).getByRole('tab', { name: 'Look up' })).toHaveAttribute('aria-selected', 'true')
    const panel = screen.getByRole('tabpanel', { name: 'Look up' })
    expect(await within(panel).findByRole('article', { name: 'Ash Wyrmling' })).toBeInTheDocument()
  })

  describe('with the library ready', () => {
    beforeEach(() => {
      GET.mockImplementation((path: string) => {
        if (path === MODULE) return Promise.resolve(ok(on))
        if (path === '/api/v1/rag/status') return Promise.resolve(ok(status))
        if (path === '/api/v1/rag/entities/{id}') return Promise.resolve(ok(entity))
        if (path === '/api/v1/rag/lookup') return Promise.resolve(fail(404, 'not_found'))
        if (path === '/api/v1/rag/jobs') return Promise.resolve(ok([]))
        return Promise.resolve(fail(404, 'not_found'))
      })
    })

    const tabNames = async () =>
      within(await screen.findByRole('tablist', { name: 'Sourcebooks' }))
        .getAllByRole('tab')
        .map((tab) => tab.textContent)

    it('hides the Ask tab and points to the Assistant when the Assistant is available', async () => {
      chatStatus.mockResolvedValue({ available: true })
      renderWithClient(<RagPage />)
      expect(await tabNames()).toEqual(['Look up', 'Library'])
      expect(screen.getByRole('link', { name: 'Open the Assistant' })).toHaveAttribute('href', '/assistant')
      expect(screen.queryByRole('textbox', { name: 'Your question' })).not.toBeInTheDocument()
      expect(screen.getByRole('tab', { name: 'Look up' })).toHaveAttribute('aria-selected', 'true')
    })

    it('keeps the Ask tab when the Assistant is available but kept from the books (the cloud model)', async () => {
      chatStatus.mockResolvedValue({ available: true, cloud: true, rulebooksWithheld: true })
      renderWithClient(<RagPage />)
      expect(await tabNames()).toEqual(['Ask', 'Look up', 'Library'])
      expect(screen.queryByRole('link', { name: 'Open the Assistant' })).not.toBeInTheDocument()
    })

    it('hides the Ask tab with the cloud model on once rulebook text may be sent', async () => {
      chatStatus.mockResolvedValue({ available: true, cloud: true, rulebooksWithheld: false })
      renderWithClient(<RagPage />)
      expect(await tabNames()).toEqual(['Look up', 'Library'])
    })

    it('keeps the Ask tab when the Assistant is not available', async () => {
      renderWithClient(<RagPage />)
      expect(await tabNames()).toEqual(['Ask', 'Look up', 'Library'])
      expect(screen.queryByRole('link', { name: 'Open the Assistant' })).not.toBeInTheDocument()
    })

    it('keeps the Ask tab drawn when a later refetch finds the Assistant available', async () => {
      const { client } = renderWithClient(<RagPage />)
      expect(await tabNames()).toEqual(['Ask', 'Look up', 'Library'])
      chatStatus.mockResolvedValue({ available: true })
      await client.invalidateQueries()
      await waitFor(() => expect(chatStatus).toHaveBeenCalledTimes(2))
      expect(await tabNames()).toEqual(['Ask', 'Look up', 'Library'])
      expect(screen.getByRole('textbox', { name: 'Your question' })).toBeInTheDocument()
    })

    it('keeps the Ask tab when the status query fails', async () => {
      chatStatus.mockRejectedValue(new Error('down'))
      renderWithClient(<RagPage />)
      expect(await tabNames()).toEqual(['Ask', 'Look up', 'Library'])
    })

    it('opens Look up on the entity from the route', async () => {
      renderWithClient(<RagPage entity="ash-wyrmling" />)
      await tabNames()
      expect(screen.getByRole('tab', { name: 'Look up' })).toHaveAttribute('aria-selected', 'true')
      const panel = screen.getByRole('tabpanel', { name: 'Look up' })
      expect(await within(panel).findByRole('article', { name: 'Ash Wyrmling' })).toBeInTheDocument()
      expect(GET).toHaveBeenCalledWith('/api/v1/rag/entities/{id}', {
        params: { path: { id: 'ash-wyrmling' } },
      })
    })

    it('a changed entity opens Look up again', async () => {
      const user = userEvent.setup()
      const { rerender, client } = renderWithClient(<RagPage entity="ash-wyrmling" />)
      await tabNames()
      await user.click(screen.getByRole('tab', { name: 'Library' }))
      rerender(
        <QueryClientProvider client={client}>
          <RagPage entity="other-entry" />
        </QueryClientProvider>,
      )
      expect(screen.getByRole('tab', { name: 'Look up' })).toHaveAttribute('aria-selected', 'true')
      await waitFor(() =>
        expect(GET).toHaveBeenCalledWith('/api/v1/rag/entities/{id}', {
          params: { path: { id: 'other-entry' } },
        }),
      )
    })

    it('opens Look up on a name from the route', async () => {
      renderWithClient(<RagPage q="ash wyrmling" />)
      await tabNames()
      expect(screen.getByRole('tab', { name: 'Look up' })).toHaveAttribute('aria-selected', 'true')
      await waitFor(() =>
        expect(GET).toHaveBeenCalledWith('/api/v1/rag/lookup', { params: { query: { q: 'ash wyrmling' } } }),
      )
    })
  })
})
