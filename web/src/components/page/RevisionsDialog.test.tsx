import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import { createRef } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import i18n from '@/i18n'
import type { PageView } from '@/api/content'

import { RevisionsDialog } from './RevisionsDialog'

const { GET, POST } = vi.hoisted(() => ({ GET: vi.fn(), POST: vi.fn() }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, POST },
}))

const revisions = [
  {
    id: '0190c0de-0000-7000-8000-0000000000a1',
    createdAt: '2026-11-02T10:00:00Z',
    updatedAt: '2026-11-02T10:00:00Z',
    author: 'Mira',
    viaTokenName: 'Laptop <b>',
    title: 'The Site',
  },
  {
    id: '0190c0de-0000-7000-8000-0000000000a0',
    createdAt: '2026-11-01T10:00:00Z',
    updatedAt: '2026-11-01T10:00:00Z',
    author: 'Mira',
    title: 'The Site',
  },
]

function renderDialog() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const page = { id: '0190c0de-0000-7000-8000-0000000000ff', title: 'The Site', dm: { version: 3 } }
  return render(
    <QueryClientProvider client={client}>
      <RevisionsDialog page={page as unknown as PageView} onClose={() => {}} returnFocusTo={createRef()} />
    </QueryClientProvider>,
  )
}

describe('RevisionsDialog attribution', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    GET.mockResolvedValue({ data: revisions, response: { ok: true, status: 200 } as Response })
  })

  it('marks a revision made through an agent token and nothing else', async () => {
    await i18n.changeLanguage('en')
    renderDialog()
    // The name is shown as plain text, never as markup.
    expect(await screen.findByText(/via Laptop <b>/)).toBeInTheDocument()
    expect(screen.getAllByText(/via /)).toHaveLength(1)
  })

  it('shows a change the DM made through the built-in assistant as via Assistant', async () => {
    await i18n.changeLanguage('en')
    GET.mockResolvedValue({
      data: [{ ...revisions[0], viaTokenName: 'Assistant' }, revisions[1]],
      response: { ok: true, status: 200 } as Response,
    })
    renderDialog()
    expect(await screen.findByText(/via Assistant/)).toBeInTheDocument()
  })

  it('says it in German too', async () => {
    await i18n.changeLanguage('de')
    renderDialog()
    expect(await screen.findByText(/über Laptop <b>/)).toBeInTheDocument()
    await i18n.changeLanguage('en')
  })
})
