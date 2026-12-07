import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import type { ChatMessage, ConfirmView } from '@/api/assistant'
import { scopeFor } from '@/api/viewer'

import { Thread } from './Thread'
import type { LiveTurn } from './useTurn'

vi.mock('@rag-module', () => ({
  RagStepCard: ({
    step,
    onSay,
    busy,
  }: {
    step: { tool: string; card?: { text?: string } }
    onSay?: (message: string) => void
    busy?: boolean
  }) =>
    step.card ? (
      <section aria-label="Sourcebooks result">
        {step.card.text}
        <button type="button" disabled={busy} onClick={() => onSay?.('roll again')}>
          Roll again
        </button>
      </section>
    ) : null,
}))
vi.mock('@/api/viewer', async (original) => ({
  ...(await original<typeof import('@/api/viewer')>()),
  useViewerScope: () => scopeFor({ id: 'dm1', role: 'dm' }, null),
}))

const confirm = (state: ConfirmView['state']): ConfirmView => ({
  state,
  tool: 'set_audience',
  description: 'Show "The Inn" to all players.',
  expiresAt: Date.now() + 600_000,
})

const live: LiveTurn = {
  conversationId: 'c1',
  userText: 'Reveal the inn',
  afterId: null,
  position: null,
  steps: [],
  confirms: [{ id: 'a1', confirm: confirm('pending') }],
  text: '',
}

const stored = (state: ConfirmView['state']): ChatMessage[] => [
  { id: 'm1', role: 'user', text: 'Reveal the inn', status: 'complete', createdAt: 1 },
  { id: 'a1', role: 'action', text: '', status: 'complete', createdAt: 2, confirm: confirm(state) },
  { id: 'm3', role: 'assistant', text: 'Done.', status: 'complete', createdAt: 3 },
]

function view(messages: ChatMessage[], turn: LiveTurn | null) {
  return (
    <QueryClientProvider client={new QueryClient()}>
      <Thread conversationId="c1" messages={messages} live={turn} stillAnswering={false} />
    </QueryClientProvider>
  )
}

describe('Thread focus', () => {
  it('moves focus to the stored card when it replaces the overlay card', async () => {
    const { rerender } = render(view([], live))
    const user = userEvent.setup()
    await user.tab()
    expect(screen.getByRole('button', { name: 'Confirm' })).toHaveFocus()
    // The turn ended: the stored rows replace the overlay, so the card is a new element.
    rerender(view(stored('pending'), live))
    expect(screen.getAllByRole('button', { name: 'Confirm' })).toHaveLength(1)
    expect(screen.getByRole('button', { name: 'Confirm' })).toHaveFocus()
  })

  it('moves focus to the answered line when the stored card is no longer waiting', async () => {
    const { rerender } = render(view([], live))
    await userEvent.setup().tab()
    rerender(view(stored('expired'), live))
    expect(screen.queryByRole('button', { name: 'Confirm' })).toBeNull()
    expect(screen.getByText(/Not confirmed in time/).closest('p')).toHaveFocus()
  })

  it('leaves focus alone when it is not on a card', () => {
    const { rerender } = render(view([], live))
    rerender(view(stored('pending'), live))
    expect(screen.getByRole('button', { name: 'Confirm' })).not.toHaveFocus()
  })
})

describe('Sourcebooks cards', () => {
  const stepMessage = (card?: Record<string, unknown>): ChatMessage => ({
    id: 's1',
    role: 'step',
    text: '',
    status: 'complete',
    createdAt: 2,
    step: { tool: 'lookup_rules', ...(card ? { card } : {}) },
  })

  it('shows a Sourcebooks card under its step', () => {
    render(view([stepMessage({ text: 'Ash Wyrmling card' })], null))
    expect(screen.getByText('Looked something up in Sourcebooks')).toBeInTheDocument()
    expect(screen.getByRole('region', { name: 'Sourcebooks result' })).toHaveTextContent('Ash Wyrmling card')
  })

  it('shows nothing for a step without a card', () => {
    render(view([stepMessage()], null))
    expect(screen.getByText('Looked something up in Sourcebooks')).toBeInTheDocument()
    expect(screen.queryByRole('region', { name: 'Sourcebooks result' })).not.toBeInTheDocument()
  })

  it('shows the card of a streamed step and sends its commands', async () => {
    const onSay = vi.fn()
    const turn: LiveTurn = {
      ...live,
      confirms: [],
      steps: [{ tool: 'ask_sourcebooks', card: { text: 'A roll' } } as LiveTurn['steps'][number]],
    }
    render(
      <QueryClientProvider client={new QueryClient()}>
        <Thread conversationId="c1" messages={[]} live={turn} stillAnswering={false} onSay={onSay} />
      </QueryClientProvider>,
    )
    expect(screen.getByText('Asked Sourcebooks')).toBeInTheDocument()
    await userEvent.setup().click(screen.getByRole('button', { name: 'Roll again' }))
    expect(onSay).toHaveBeenCalledWith('roll again')
  })
})
