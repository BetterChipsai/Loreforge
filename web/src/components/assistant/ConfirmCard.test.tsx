import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { ConfirmView } from '@/api/assistant'
import { scopeFor, type ViewerScope } from '@/api/viewer'

import { ConfirmCard } from './ConfirmCard'

const { POST, viewer } = vi.hoisted(() => ({ POST: vi.fn(), viewer: { scope: null as ViewerScope | null } }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { POST },
}))
vi.mock('@/api/viewer', async (original) => ({
  ...(await original<typeof import('@/api/viewer')>()),
  useViewerScope: () => viewer.scope,
}))

const view = (state: ConfirmView['state'], extra: Partial<ConfirmView> = {}): ConfirmView => ({
  state,
  tool: 'set_audience',
  description: 'Show "The Inn" to all players.',
  expiresAt: Date.now() + 60_000,
  ...extra,
})

function renderCard(confirm: ConfirmView, props: { superseded?: boolean; onAnswered?: () => void } = {}) {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <ConfirmCard conversationId="c1" actionId="a1" confirm={confirm} {...props} />
    </QueryClientProvider>,
  )
}

beforeEach(() => {
  POST.mockReset()
  viewer.scope = scopeFor({ id: 'dm1', role: 'dm' }, null)
})

describe('ConfirmCard', () => {
  it('names its buttons and ties them to the description', () => {
    renderCard(view('pending'))
    const article = screen.getByRole('article', { name: 'Waiting for your confirmation' })
    expect(article).toBeInTheDocument()
    const confirm = screen.getByRole('button', { name: 'Confirm' })
    expect(confirm).toHaveAccessibleDescription('Show "The Inn" to all players.')
    expect(screen.getByRole('button', { name: 'Decline' })).toBeInTheDocument()
    expect(screen.getByText(/Sending a message cancels this/)).toBeInTheDocument()
  })

  it('renders an HTML-looking description as text', () => {
    const { container } = renderCard(
      view('pending', { description: '<img src=x onerror=alert(1)> <b>hi</b>' }),
    )
    expect(screen.getByText('<img src=x onerror=alert(1)> <b>hi</b>')).toBeInTheDocument()
    expect(container.querySelector('img, b')).toBeNull()
  })

  it.each([
    ['confirmed', /Confirmed\./],
    ['declined', /Declined\./],
    ['expired', /Not confirmed in time\./],
    ['failed', /Confirmed, but not applied\. Something went wrong\./],
  ] as const)('shows %s as one line without buttons', (state, words) => {
    renderCard(view(state))
    expect(screen.getByText(words)).toBeInTheDocument()
    expect(screen.queryByRole('button')).toBeNull()
  })

  it('treats a pending card with a newer message as expired', () => {
    renderCard(view('pending'), { superseded: true })
    expect(screen.getByText(/Not confirmed in time\./)).toBeInTheDocument()
    expect(screen.queryByRole('button')).toBeNull()
  })

  it('renders nothing outside the DM own view', () => {
    viewer.scope = scopeFor({ id: 'dm1', role: 'dm' }, 'p1')
    const { container } = renderCard(view('pending'))
    expect(container).toBeEmptyDOMElement()
  })

  it('posts Confirm once and then calls onAnswered', async () => {
    POST.mockResolvedValue({
      data: {
        id: 'a1',
        role: 'action',
        text: '',
        status: 'complete',
        createdAt: 1,
        confirm: view('confirmed'),
      },
      response: { ok: true, status: 200 },
    })
    const onAnswered = vi.fn()
    renderCard(view('pending'), { onAnswered })
    await userEvent.setup().click(screen.getByRole('button', { name: 'Confirm' }))
    expect(await screen.findByText(/Confirmed\./)).toBeInTheDocument()
    expect(POST).toHaveBeenCalledTimes(1)
    expect(onAnswered).toHaveBeenCalled()
  })

  it('keeps focus on the card when the answer fails', async () => {
    POST.mockRejectedValue(new Error('network down'))
    const onAnswered = vi.fn()
    renderCard(view('pending'), { onAnswered })
    await userEvent.setup().click(screen.getByRole('button', { name: 'Confirm' }))
    await waitFor(() => expect(POST).toHaveBeenCalledTimes(1))
    expect(await screen.findByRole('button', { name: 'Confirm' })).toBeInTheDocument()
    expect(onAnswered).not.toHaveBeenCalled()
  })
})
