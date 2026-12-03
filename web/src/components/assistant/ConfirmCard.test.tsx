import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import type { ConfirmView } from '@/api/assistant'
import { scopeFor, type ViewerScope } from '@/api/viewer'

import i18n from '@/i18n'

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

afterEach(async () => {
  vi.useRealTimers()
  await i18n.changeLanguage('en')
})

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
    expect(screen.getByText(/Replaced by a newer message\./)).toBeInTheDocument()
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

  it.each(['Confirm', 'Decline'])(
    'keeps focus on %s when the answer fails, so it can be tried again',
    async (name) => {
      POST.mockRejectedValue(new Error('network down'))
      const onAnswered = vi.fn()
      renderCard(view('pending'), { onAnswered })
      const user = userEvent.setup()
      await user.click(screen.getByRole('button', { name }))
      await waitFor(() => expect(POST).toHaveBeenCalledTimes(1))
      await screen.findByRole('alert')
      expect(screen.getByRole('button', { name })).toHaveFocus()
      expect(onAnswered).not.toHaveBeenCalled()
      await user.keyboard('{Enter}')
      await waitFor(() => expect(POST).toHaveBeenCalledTimes(2))
    },
  )

  it('keeps focus on the pressed button while the answer is on its way', async () => {
    POST.mockReturnValue(new Promise(() => {}))
    renderCard(view('pending'))
    const user = userEvent.setup()
    await user.click(screen.getByRole('button', { name: 'Confirm' }))
    await waitFor(() => expect(POST).toHaveBeenCalledTimes(1))
    // Not `disabled`: a browser drops the focus of a button that becomes disabled.
    expect(screen.getByRole('button', { name: 'Confirm' })).not.toBeDisabled()
    expect(screen.getByRole('button', { name: 'Confirm' })).toHaveFocus()
    // A second press while it runs sends nothing.
    await user.click(screen.getByRole('button', { name: 'Confirm' }))
    await user.click(screen.getByRole('button', { name: 'Decline' }))
    expect(POST).toHaveBeenCalledTimes(1)
  })

  it('says a card was replaced by a newer message, and differently from one that ran out of time', () => {
    const { unmount } = renderCard(view('expired', { outcome: 'superseded' }))
    expect(screen.getByText(/Replaced by a newer message\./)).toBeInTheDocument()
    expect(screen.queryByText(/Not confirmed in time/)).toBeNull()
    unmount()
    renderCard(view('expired', { outcome: 'timeout' }))
    expect(screen.getByText(/Not confirmed in time\./)).toBeInTheDocument()
    expect(screen.queryByText(/Replaced by a newer message/)).toBeNull()
  })

  it('formats the valid-until time in the interface language', async () => {
    const expiresAt = new Date(2030, 0, 1, 15, 5).getTime()
    const { unmount } = renderCard(view('pending', { expiresAt }))
    expect(screen.getByText(/Valid until 3:05\s?PM\./)).toBeInTheDocument()
    unmount()
    await i18n.changeLanguage('de')
    renderCard(view('pending', { expiresAt }))
    expect(screen.getByText(/Gültig bis 15:05\./)).toBeInTheDocument()
  })

  it('turns into the expired line when its time passes, without a click', async () => {
    vi.useFakeTimers()
    renderCard(view('pending', { expiresAt: Date.now() + 5_000 }))
    expect(screen.getByRole('button', { name: 'Confirm' })).toBeInTheDocument()
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_001)
    })
    expect(screen.getByText(/Not confirmed in time\./)).toBeInTheDocument()
    expect(screen.queryByRole('button')).toBeNull()
    expect(POST).not.toHaveBeenCalled()
  })

  it('shows a card that is already past its time as expired at once', () => {
    renderCard(view('pending', { expiresAt: Date.now() - 1 }))
    expect(screen.getByText(/Not confirmed in time\./)).toBeInTheDocument()
    expect(screen.queryByRole('button')).toBeNull()
  })

  it('refreshes the conversation of the view the click was made in, not the one after a switch', async () => {
    const client = new QueryClient()
    const invalidate = vi.spyOn(client, 'invalidateQueries')
    let reply!: (value: unknown) => void
    POST.mockReturnValue(
      new Promise((resolve) => {
        reply = resolve
      }),
    )
    const tree = (
      <QueryClientProvider client={client}>
        <ConfirmCard conversationId="c1" actionId="a1" confirm={view('pending')} />
      </QueryClientProvider>
    )
    const { rerender } = render(tree)
    await userEvent.click(screen.getByRole('button', { name: 'Confirm' }))
    await waitFor(() => expect(POST).toHaveBeenCalled())
    viewer.scope = scopeFor({ id: 'dm1', role: 'dm' }, 'p1')
    rerender(tree)
    await act(async () => {
      reply({ data: { confirm: view('confirmed') }, response: { ok: true } })
    })
    await waitFor(() => expect(invalidate).toHaveBeenCalled())
    const keys = invalidate.mock.calls.map((call) => JSON.stringify(call[0]?.queryKey))
    const mine = keys.filter((key) => key.includes('assistant') || key.includes('chat'))
    expect(mine.length).toBeGreaterThan(0)
    expect(mine.some((key) => key.includes('as:p1'))).toBe(false)
  })
})
