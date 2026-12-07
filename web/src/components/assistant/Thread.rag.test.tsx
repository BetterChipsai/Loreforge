import '@/i18n'
import '@/modules/rag/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it, vi } from 'vitest'

import type { ChatMessage } from '@/api/assistant'
import { lookupStatblock } from '@/modules/rag/testing'

import { Thread } from './Thread'

// The real module, not the stand-in: the lazy card chunk and its validation run for real.
vi.mock('@rag-module', async () => await import('@/modules/rag/index'))
vi.mock('@/modules/rag/api/fetch', () => ({ ragFetch: { GET: vi.fn(), POST: vi.fn(), DELETE: vi.fn() } }))
// Not the original: it reaches `@rag-module` through the session, which is being built right here.
vi.mock('@/api/viewer', () => {
  const scope = { key: 'dm', headers: {}, isDm: true, viewingAs: null }
  return { useViewerScope: () => scope }
})
vi.mock('@tanstack/react-router', async (original) => ({
  ...(await original<typeof import('@tanstack/react-router')>()),
  useNavigate: () => vi.fn(),
  Link: ({ children }: { children: ReactNode }) => <a href="/x">{children}</a>,
}))

const stepMessage = (card: unknown): ChatMessage => ({
  id: 's1',
  role: 'step',
  text: '',
  status: 'complete',
  createdAt: 1,
  step: { tool: 'lookup_rules', card } as ChatMessage['step'],
})

const view = (card: unknown) => (
  <QueryClientProvider client={new QueryClient()}>
    <Thread conversationId="c1" messages={[stepMessage(card)]} live={null} stillAnswering={false} />
  </QueryClientProvider>
)

describe('Thread with the Sourcebooks module', () => {
  it('shows the entry of a valid lookup card', async () => {
    render(view(lookupStatblock))
    expect(await screen.findByRole('region', { name: 'Sourcebooks result' })).toBeInTheDocument()
    expect(await screen.findByRole('article', { name: 'Ash Wyrmling' })).toBeInTheDocument()
  })

  it('shows nothing for a corrupt card, only the step line', async () => {
    render(view({ kind: 'statblock' }))
    expect(screen.getByText('Looked something up in Sourcebooks')).toBeInTheDocument()
    await new Promise((resolve) => setTimeout(resolve, 50))
    expect(screen.queryByRole('region', { name: 'Sourcebooks result' })).not.toBeInTheDocument()
  })
})
