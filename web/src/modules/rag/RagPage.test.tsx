import '@/i18n'
import './i18n'

import type { UseQueryResult } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError, type RagStatus } from './api/client'
import RagPage from './RagPage'
import { StatusCard } from './StatusCard'
import { entity, fail, ok, renderWithClient, status, suggestionTurn } from './testing'

const { GET, POST } = vi.hoisted(() => ({ GET: vi.fn(), POST: vi.fn() }))
vi.mock('./api/fetch', () => ({ ragFetch: { GET, POST, DELETE: vi.fn() } }))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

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

  it('shows what a ready library holds', () => {
    card({ data: status })
    const ready = screen.getByRole('region', { name: 'Library status' })
    expect(ready).toHaveTextContent('The library is ready.')
    expect(ready).toHaveTextContent('5 entries · 2 books · 24 passages')
    expect(ready).toHaveTextContent('Model: qwen2.5:14b-instruct-q4_K_M · Service version 0.1.0')
    expect(ready).not.toHaveTextContent('language model')
  })

  it('says when answers come without the language model', () => {
    card({ data: { ...status, llm: { enabled: true, model: 'qwen', available: false } } })
    expect(screen.getByText(/Answers come straight from the books, without the model\./)).toBeInTheDocument()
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
  })

  it('shows the tabs only when the service can be used', async () => {
    GET.mockResolvedValue(ok({ ...status, configured: false, reachable: false, ready: false, stats: null }))
    renderWithClient(<RagPage />)
    expect(await screen.findByText(/isn’t set up on this server/)).toBeInTheDocument()
    expect(screen.getByRole('heading', { level: 1, name: 'Sourcebooks' })).toBeInTheDocument()
    expect(screen.queryByRole('tablist')).not.toBeInTheDocument()
  })

  it('switches tabs, keeping the conversation; View entry opens Look up', async () => {
    GET.mockImplementation((path: string) => {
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
})
