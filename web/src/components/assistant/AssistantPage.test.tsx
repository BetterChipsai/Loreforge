import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useEffect, useState } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { ChatEvent, ChatMessage, ConversationDetail } from '@/api/assistant'
import { ApiRequestError } from '@/api/client'
import { scopeFor, type ViewerScope } from '@/api/viewer'

import { AssistantPage, type AssistantLocation } from './AssistantPage'

const { GET, POST, DELETE, send, viewer } = vi.hoisted(() => ({
  GET: vi.fn(),
  POST: vi.fn(),
  DELETE: vi.fn(),
  send: vi.fn(),
  viewer: { scope: null as ViewerScope | null },
}))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, POST, DELETE },
}))
// Vitest resolves `@rag-module` to the inert stand-in, so a stub plays the module's card.
vi.mock('@rag-module', () => ({
  RagStepCard: ({
    step,
    onSay,
    busy,
  }: {
    step: { card?: { text?: string } }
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
vi.mock('@/api/assistantStream', () => ({ sendMessage: send }))
vi.mock('@/api/viewer', async (original) => ({
  ...(await original<typeof import('@/api/viewer')>()),
  useViewerScope: () => viewer.scope,
}))

const PLAYER: ViewerScope = scopeFor({ id: 'p1', role: 'player' }, null)
const DM: ViewerScope = scopeFor({ id: 'dm1', role: 'dm' }, null)
const AS_PLAYER: ViewerScope = scopeFor({ id: 'dm1', role: 'dm' }, 'p1')
const PAGE_ID = '0190a3b4-0000-7000-8000-000000000001'

const ok = (data: unknown, status = 200) => ({ data, response: { ok: true, status } })
const fail = (status: number, code: string) => ({
  error: { error: { code, message: code } },
  response: { ok: false, status, headers: new Headers() },
})

interface Backend {
  available: boolean
  cloud?: boolean
  conversations: Array<{ id: string; title: string; updatedAt: number }>
  details: Record<string, ConversationDetail>
}

let backend: Backend

function serve() {
  GET.mockImplementation((path: string, options?: { params?: { path: { id: string } } }) => {
    if (path === '/api/v1/chat/status')
      return Promise.resolve(
        ok({
          available: backend.available,
          maxMessageChars: 100,
          cloud: backend.cloud ?? false,
          rulebooksWithheld: false,
        }),
      )
    if (path === '/api/v1/chat/conversations') return Promise.resolve(ok({ items: backend.conversations }))
    const detail = backend.details[options?.params?.path.id ?? '']
    return Promise.resolve(detail ? ok(detail) : fail(404, 'not_found'))
  })
}

function detail(id: string, messages: ChatMessage[], answering = false): ConversationDetail {
  return { conversation: { id, title: 'Chat', updatedAt: 1 }, messages, answering }
}

const message = (
  id: string,
  role: ChatMessage['role'],
  text: string,
  extra: Partial<ChatMessage> = {},
): ChatMessage => ({
  id,
  role,
  text,
  status: 'complete',
  createdAt: 1,
  ...extra,
})

/** A stream the test feeds by hand. */
function controlled() {
  const queue: ChatEvent[] = []
  let wake: () => void = () => undefined
  let ended = false
  let failure: unknown = null
  async function* run() {
    for (;;) {
      if (failure) throw failure as Error
      const next = queue.shift()
      if (next) {
        yield next
        continue
      }
      if (ended) return
      await new Promise<void>((resolve) => (wake = resolve))
    }
  }
  return {
    run,
    push(event: ChatEvent) {
      queue.push(event)
      wake()
    },
    end() {
      ended = true
      wake()
    },
    fail(error: unknown) {
      failure = error
      wake()
    },
  }
}

/** Renders the page again, as when the viewer's scope changed under it. */
const host = { rerender: () => undefined as void }

function Host({ start }: { start: AssistantLocation }) {
  const [at, setAt] = useState(start)
  const [, setTick] = useState(0)
  useEffect(() => {
    host.rerender = () => setTick((tick) => tick + 1)
  }, [])
  return <AssistantPage conversationId={at.c} composing={at.composing} onNavigate={setAt} />
}

function renderPage(start: AssistantLocation = {}) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const root = createRootRoute({ component: () => <Host start={start} /> })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  const view = render(
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return { user: userEvent.setup(), queryClient, ...view }
}

const box = () => screen.findByRole('textbox', { name: 'Your message' })

beforeEach(() => {
  for (const mock of [GET, POST, DELETE, send]) mock.mockReset()
  viewer.scope = PLAYER
  backend = { available: true, conversations: [], details: {} }
  serve()
})

describe('the assistant page', () => {
  it('says so when the assistant is not available, and lists nothing', async () => {
    backend.available = false
    renderPage()
    expect(await screen.findByText('The assistant is not available.')).toBeInTheDocument()
    expect(screen.queryByRole('textbox')).toBeNull()
    expect(GET).not.toHaveBeenCalledWith('/api/v1/chat/conversations', expect.anything())
  })

  it('points a DM to Modules when the assistant is not available, and nobody else', async () => {
    backend.available = false
    viewer.scope = DM
    const { unmount } = renderPage()
    expect(await screen.findByRole('link', { name: 'Open modules' })).toHaveAttribute(
      'href',
      '/admin/modules',
    )
    unmount()
    viewer.scope = PLAYER
    renderPage()
    expect(await screen.findByText('The assistant is not available.')).toBeInTheDocument()
    expect(screen.queryByRole('link', { name: 'Open modules' })).toBeNull()
  })

  it.each([
    ['a player', PLAYER],
    ['a DM', DM],
  ])('tells %s that the cloud model gets what they type', async (_who, scope) => {
    backend.cloud = true
    viewer.scope = scope
    renderPage()
    expect(await screen.findByText(/Cloud model: what you type here/)).toHaveTextContent(/sent to Anthropic/)
  })

  it('has no cloud line while the model is on the server', async () => {
    renderPage()
    await screen.findByText('No chats yet.')
    expect(screen.queryByText(/sent to Anthropic/)).toBeNull()
  })

  it('shows an empty list and a way to start', async () => {
    renderPage()
    expect(await screen.findByText('No chats yet.')).toBeInTheDocument()
    expect(screen.getByText(/Your chats are private to you/)).toBeInTheDocument()
    expect(await box()).toBeEnabled()
  })

  it('opens a stored chat: a step links to its page, a step the viewer cannot open is plain text', async () => {
    backend.conversations = [{ id: 'c1', title: 'The Goose', updatedAt: 1 }]
    backend.details.c1 = detail('c1', [
      message('1', 'user', 'Who runs it?'),
      message('2', 'step', '', {
        step: { tool: 'get_page', label: 'The Gilded Goose', link: { kind: 'page', id: PAGE_ID } },
      }),
      message('3', 'step', '', { step: { tool: 'get_page', label: 'Gone Page' } }),
      message('4', 'step', '', { step: { tool: 'search' } }),
      message('5', 'assistant', 'Ask [[Mira|page:abc]].', { status: 'interrupted' }),
    ])
    renderPage({ c: 'c1' })

    const link = await screen.findByRole('link', { name: 'Looked up: The Gilded Goose' })
    expect(link).toHaveAttribute('href', expect.stringContaining(PAGE_ID))
    expect(screen.getByText('Looked up: Gone Page')).toBeInTheDocument()
    expect(screen.queryByRole('link', { name: 'Looked up: Gone Page' })).toBeNull()
    expect(screen.getByText('Searched the wiki')).toBeInTheDocument()
    expect(screen.getByText('Ask Mira.')).toBeInTheDocument()
    expect(screen.getByText('Answer stopped')).toBeInTheDocument()
    expect(screen.getByRole('log', { name: 'Conversation' })).toBeInTheDocument()
  })

  it('links the pages an answer names when the server sends them as links', async () => {
    backend.conversations = [{ id: 'c1', title: 'The King', updatedAt: 1 }]
    backend.details.c1 = detail('c1', [
      message('1', 'user', 'Where is the Pale King?'),
      message('2', 'assistant', 'Ask The Pale King or Tobin.', {
        parts: [
          { type: 'text', text: 'Ask ' },
          { type: 'link', text: 'The Pale King', link: { kind: 'page', id: PAGE_ID } },
          { type: 'text', text: ' or Tobin.' },
        ],
      }),
    ])
    renderPage({ c: 'c1' })

    const link = await screen.findByRole('link', { name: 'The Pale King' })
    expect(link).toHaveAttribute('href', expect.stringContaining(PAGE_ID))
    expect(screen.queryByRole('link', { name: 'Tobin' })).toBeNull()
    expect(link.closest('p')).toHaveTextContent('Ask The Pale King or Tobin.')
  })

  it('sends: waiting, steps, deltas, then the stored answer replaces the live one', async () => {
    const stream = controlled()
    send.mockReturnValue(stream.run())
    backend.details.c9 = detail('c9', [])
    POST.mockResolvedValue(ok({ id: 'c9', title: '', updatedAt: 1 }, 201))
    const { user } = renderPage()

    await user.type(await box(), 'Who runs it?{Enter}')
    expect(POST).toHaveBeenCalledWith('/api/v1/chat/conversations', expect.anything())
    await waitFor(() =>
      expect(send).toHaveBeenCalledWith(
        expect.objectContaining({ conversationId: 'c9', message: 'Who runs it?', headers: {} }),
      ),
    )
    expect(await screen.findByText('Who runs it?')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Stop' })).toBeInTheDocument()
    // Read-only, not disabled: focus stays in the box while the answer is written.
    expect(screen.getByRole('textbox', { name: 'Your message' })).toHaveAttribute('readonly')
    expect(screen.getByRole('textbox', { name: 'Your message' })).toHaveAttribute('aria-disabled', 'true')

    act(() => {
      stream.push({ type: 'waiting', position: 3 })
    })
    expect(await screen.findByRole('status')).toHaveTextContent('Waiting for the assistant. 2 ahead of you.')
    act(() => {
      stream.push({ type: 'waiting', position: 1 })
    })
    expect(await screen.findByRole('status')).toHaveTextContent('You are next.')
    // A player is never told their place in line (position 0).
    act(() => {
      stream.push({ type: 'waiting', position: 0 })
    })
    await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent(/^Waiting for the assistant\.$/))

    act(() =>
      stream.push({
        type: 'step',
        step: { tool: 'get_page', label: 'The Gilded Goose', link: { kind: 'page', id: PAGE_ID } },
      }),
    )
    expect(await screen.findByRole('link', { name: 'Looked up: The Gilded Goose' })).toBeInTheDocument()
    expect(screen.getByRole('status')).toHaveTextContent('Thinking')

    act(() => {
      stream.push({ type: 'delta', text: 'Mira ' })
    })
    act(() => {
      stream.push({ type: 'delta', text: 'runs it.' })
    })
    expect(await screen.findByText('Mira runs it.')).toBeInTheDocument()
    expect(screen.queryByRole('status')).toBeNull()

    // The stored rows are what the page shows once the turn ends.
    backend.conversations = [{ id: 'c9', title: 'Who runs it?', updatedAt: 2 }]
    backend.details.c9 = detail('c9', [
      message('1', 'user', 'Who runs it?'),
      message('2', 'step', '', {
        step: { tool: 'get_page', label: 'The Gilded Goose', link: { kind: 'page', id: PAGE_ID } },
      }),
      message('3', 'assistant', 'Mira runs it.'),
    ])
    act(() => {
      stream.push({ type: 'done', message: message('3', 'assistant', 'Mira runs it.') })
      stream.end()
    })
    expect(await screen.findByRole('button', { name: 'Send' })).toBeInTheDocument()
    expect(screen.getAllByText('Who runs it?').length).toBeGreaterThan(0)
    expect(screen.getAllByText('Mira runs it.')).toHaveLength(1)
    expect(screen.getAllByRole('link', { name: 'Looked up: The Gilded Goose' })).toHaveLength(1)
  })

  it('shows an error event and keeps the partial answer the server stored', async () => {
    backend.conversations = [{ id: 'c1', title: 'T', updatedAt: 1 }]
    backend.details.c1 = detail('c1', [])
    const stream = controlled()
    send.mockReturnValue(stream.run())
    const { user } = renderPage({ c: 'c1' })
    await user.type(await box(), 'Hello{Enter}')

    backend.details.c1 = detail('c1', [
      message('1', 'user', 'Hello'),
      message('2', 'assistant', 'Half an', { status: 'interrupted' }),
    ])
    act(() => {
      stream.push({ type: 'error', error: { code: 'chat_timeout', message: 'x' } })
      stream.end()
    })
    expect(await screen.findByRole('alert')).toHaveTextContent('The answer took too long and was stopped.')
    expect(await screen.findByText('Half an')).toBeInTheDocument()
    expect(screen.getByText('Answer stopped')).toBeInTheDocument()
  })

  it('shows a refusal and brings the draft back', async () => {
    backend.conversations = [{ id: 'c1', title: 'T', updatedAt: 1 }]
    backend.details.c1 = detail('c1', [])
    send.mockImplementation(async function* () {
      await Promise.resolve()
      yield* []
      throw new ApiRequestError(409, 'chat_turn_in_progress', 'busy')
    })
    const { user } = renderPage({ c: 'c1' })
    const input = await box()
    await user.type(input, 'Hello again{Enter}')

    expect(await screen.findByRole('alert')).toHaveTextContent('Wait for the current answer to finish.')
    await waitFor(() => expect(input).toHaveValue('Hello again'))
  })

  it('Stop asks the server to stop and ends the stream', async () => {
    backend.conversations = [{ id: 'c1', title: 'T', updatedAt: 1 }]
    backend.details.c1 = detail('c1', [])
    POST.mockResolvedValue(ok(undefined, 204))
    const signals: AbortSignal[] = []
    send.mockImplementation(({ signal }: { signal: AbortSignal }) => {
      signals.push(signal)
      return (async function* () {
        await new Promise((_resolve, reject) =>
          signal.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError'))),
        )
        yield* []
      })()
    })
    const { user } = renderPage({ c: 'c1' })
    await user.type(await box(), 'Long one{Enter}')
    await user.click(await screen.findByRole('button', { name: 'Stop' }))

    expect(POST).toHaveBeenCalledWith(
      '/api/v1/chat/conversations/{id}/stop',
      expect.objectContaining({ params: { path: { id: 'c1' } } }),
    )
    await waitFor(() => expect(signals[0]?.aborted).toBe(true))
    expect(await screen.findByRole('button', { name: 'Send' })).toBeInTheDocument()
  })

  it('gives focus back to the message box when the answer ends', async () => {
    backend.conversations = [{ id: 'c1', title: 'T', updatedAt: 1 }]
    backend.details.c1 = detail('c1', [])
    const stream = controlled()
    send.mockReturnValue(stream.run())
    const { user } = renderPage({ c: 'c1' })
    const input = await box()
    await user.type(input, 'Hello{Enter}')
    expect(await screen.findByRole('button', { name: 'Stop' })).toBeInTheDocument()
    // Focus never left the box while the answer was written.
    expect(input).toHaveFocus()
    backend.details.c1 = detail('c1', [message('1', 'user', 'Hello'), message('2', 'assistant', 'Hi.')])
    act(() => {
      stream.push({ type: 'done', message: message('2', 'assistant', 'Hi.') })
      stream.end()
    })
    expect(await screen.findByRole('button', { name: 'Send' })).toBeInTheDocument()
    expect(input).toHaveFocus()
  })

  it('does not let a second chat take over the answer being streamed in the first', async () => {
    backend.conversations = [
      { id: 'c1', title: 'First', updatedAt: 2 },
      { id: 'c2', title: 'Second', updatedAt: 1 },
    ]
    backend.details.c1 = detail('c1', [])
    backend.details.c2 = detail('c2', [])
    const stream = controlled()
    send.mockReturnValue(stream.run())
    const { user } = renderPage({ c: 'c1' })
    await user.type(await box(), 'Hello{Enter}')
    act(() => {
      stream.push({ type: 'delta', text: 'Streaming in one' })
    })
    expect(await screen.findByText('Streaming in one')).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Second' }))
    // One answer at a time: the other chat can't send, and the first one's words stay out of it.
    expect(await screen.findByRole('button', { name: 'Stop' })).toBeInTheDocument()
    expect(screen.getByRole('textbox', { name: 'Your message' })).toHaveAttribute('readonly')
    expect(screen.queryByText('Streaming in one')).toBeNull()
    expect(send).toHaveBeenCalledTimes(1)
  })

  it('drops a turn error when another chat opens', async () => {
    backend.conversations = [
      { id: 'c1', title: 'First', updatedAt: 2 },
      { id: 'c2', title: 'Second', updatedAt: 1 },
    ]
    backend.details.c1 = detail('c1', [])
    backend.details.c2 = detail('c2', [])
    send.mockImplementation(async function* () {
      await Promise.resolve()
      yield* []
      throw new ApiRequestError(409, 'chat_turn_in_progress', 'busy')
    })
    const { user } = renderPage({ c: 'c1' })
    await user.type(await box(), 'Hello{Enter}')
    expect(await screen.findByRole('alert')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Second' }))
    await waitFor(() => expect(screen.queryByRole('alert')).toBeNull())
  })

  it('shows the question and the answer once while the stored rows replace the live ones', async () => {
    backend.conversations = [{ id: 'c1', title: 'T', updatedAt: 1 }]
    backend.details.c1 = detail('c1', [])
    const stream = controlled()
    send.mockReturnValue(stream.run())
    const { user, queryClient } = renderPage({ c: 'c1' })
    await user.type(await box(), 'Hello{Enter}')
    act(() => {
      stream.push({ type: 'delta', text: 'Hi there.' })
    })
    expect(await screen.findByText('Hi there.')).toBeInTheDocument()
    // The refetch lands while the stream's overlay is still set.
    backend.details.c1 = detail('c1', [message('1', 'user', 'Hello'), message('2', 'assistant', 'Hi there.')])
    await act(() => queryClient.invalidateQueries())
    await waitFor(() => expect(screen.getAllByText('Hi there.')).toHaveLength(1))
    expect(screen.getAllByText('Hello')).toHaveLength(1)
  })

  it('polls a chat that is still answering and shows that', async () => {
    backend.conversations = [{ id: 'c1', title: 'T', updatedAt: 1 }]
    backend.details.c1 = detail('c1', [message('1', 'user', 'Hello')], true)
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      renderPage({ c: 'c1' })
      expect(await screen.findByText('Still answering…')).toBeInTheDocument()
      expect(screen.getByRole('button', { name: 'Stop' })).toBeInTheDocument()
      const reads = () => GET.mock.calls.filter(([path]) => path === '/api/v1/chat/conversations/{id}').length
      const before = reads()
      backend.details.c1 = detail('c1', [
        message('1', 'user', 'Hello'),
        message('2', 'assistant', 'All done.'),
      ])
      await act(async () => {
        await vi.advanceTimersByTimeAsync(2100)
      })
      expect(reads()).toBeGreaterThan(before)
      expect(await screen.findByText('All done.')).toBeInTheDocument()
      expect(screen.queryByText('Still answering…')).toBeNull()
    } finally {
      vi.useRealTimers()
    }
  })

  it('says a chat is not available when the server does not know it', async () => {
    renderPage({ c: 'someone-elses' })
    expect(await screen.findByText('That chat is not available.')).toBeInTheDocument()
    expect(screen.getAllByRole('button', { name: 'New chat' }).length).toBeGreaterThan(0)
  })

  it('deletes a chat after confirming, and leaves it when it is open', async () => {
    backend.conversations = [{ id: 'c1', title: 'The Goose', updatedAt: 1 }]
    backend.details.c1 = detail('c1', [])
    DELETE.mockResolvedValue(ok(undefined, 204))
    const { user } = renderPage({ c: 'c1' })

    await user.click(await screen.findByRole('button', { name: 'Delete chat: The Goose' }))
    const dialog = await screen.findByRole('dialog', { name: 'Delete this chat?' })
    expect(DELETE).not.toHaveBeenCalled()
    backend.conversations = []
    await user.click(within(dialog).getByRole('button', { name: 'Delete chat' }))

    expect(DELETE).toHaveBeenCalledWith(
      '/api/v1/chat/conversations/{id}',
      expect.objectContaining({ params: { path: { id: 'c1' } } }),
    )
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    expect(await screen.findByText('No chats yet.')).toBeInTheDocument()
  })

  it('sends the view header when a DM chats as a player, and caches under that view', async () => {
    viewer.scope = AS_PLAYER
    const stream = controlled()
    send.mockReturnValue(stream.run())
    backend.details.c5 = detail('c5', [])
    POST.mockResolvedValue(ok({ id: 'c5', title: '', updatedAt: 1 }, 201))
    const { user, queryClient } = renderPage()

    await user.type(await box(), 'Hi{Enter}')
    await waitFor(() => expect(send).toHaveBeenCalled())
    expect(send).toHaveBeenCalledWith(expect.objectContaining({ headers: { 'X-View-As': 'p1' } }))
    expect(POST).toHaveBeenCalledWith(
      '/api/v1/chat/conversations',
      expect.objectContaining({ headers: { 'X-View-As': 'p1' } }),
    )
    expect(screen.getByText(/Chats are separate for each view/)).toBeInTheDocument()
    expect(
      queryClient.getQueryCache().findAll({ queryKey: ['v', 'as:p1', 'assistant'] }).length,
    ).toBeGreaterThan(0)
    expect(queryClient.getQueryCache().findAll({ queryKey: ['v', 'dm', 'assistant'] })).toHaveLength(0)
    act(() => {
      stream.end()
    })
  })

  it('refreshes the list of the view that sent a create, not the one shown when it answers', async () => {
    viewer.scope = DM
    let answer: (value: unknown) => void = () => undefined
    POST.mockReturnValue(new Promise((resolve) => (answer = resolve)))
    send.mockReturnValue(controlled().run())
    const { user, queryClient } = renderPage()
    await user.type(await box(), 'Hi{Enter}')
    await waitFor(() => expect(POST).toHaveBeenCalled())
    const spy = vi.spyOn(queryClient, 'invalidateQueries')

    viewer.scope = AS_PLAYER
    act(() => host.rerender())
    act(() => {
      answer(ok({ id: 'c7', title: '', updatedAt: 1 }, 201))
    })

    await waitFor(() => expect(spy).toHaveBeenCalled())
    const keys = spy.mock.calls.map(([filters]) => JSON.stringify(filters?.queryKey))
    expect(keys).toContain(JSON.stringify(['v', 'dm', 'assistant', 'conversations']))
    expect(keys.every((key) => !key.includes('as:p1'))).toBe(true)
  })
})

describe('confirm cards (ADR-150)', () => {
  const card = (
    state: NonNullable<ChatMessage['confirm']>['state'] = 'pending',
    extra: Partial<NonNullable<ChatMessage['confirm']>> = {},
  ): ChatMessage =>
    message('a1', 'action', 'Show "The Inn" to all players.', {
      confirm: {
        state,
        tool: 'set_audience',
        description: 'Show "The Inn" to all players. Now: only you.',
        expiresAt: Date.now() + 600_000,
        ...extra,
      },
    })

  const open = (messages: ChatMessage[]) => {
    backend.conversations = [{ id: 'c1', title: 'T', updatedAt: 1 }]
    backend.details.c1 = detail('c1', messages)
  }

  it('shows a stored card to the DM, with its description as plain text', async () => {
    viewer.scope = DM
    open([
      message('1', 'user', 'Reveal the inn'),
      card('pending', { description: 'Show <b>The Inn</b> to all players.' }),
    ])
    renderPage({ c: 'c1' })
    const article = await screen.findByRole('article', { name: 'Waiting for your confirmation' })
    expect(within(article).getByText('Show <b>The Inn</b> to all players.')).toBeInTheDocument()
    expect(within(article).getByRole('button', { name: 'Confirm' })).toBeEnabled()
    expect(within(article).getByRole('button', { name: 'Decline' })).toBeEnabled()
    expect(screen.getByText(/Anything players would see needs your confirmation/)).toBeInTheDocument()
  })

  it('shows no card in a view-as or a player chat', async () => {
    open([message('1', 'user', 'Hi'), card()])
    for (const scope of [AS_PLAYER, PLAYER]) {
      viewer.scope = scope
      const { unmount } = renderPage({ c: 'c1' })
      expect(await screen.findByText('Hi')).toBeInTheDocument()
      expect(screen.queryByRole('article')).toBeNull()
      expect(screen.queryByRole('button', { name: 'Confirm' })).toBeNull()
      unmount()
    }
  })

  it('confirms once, disables the buttons meanwhile, reads the chat again and focuses the box', async () => {
    viewer.scope = DM
    open([message('1', 'user', 'Reveal the inn'), card()])
    let release: (value: unknown) => void = () => undefined
    POST.mockReturnValue(new Promise((resolve) => (release = resolve)))
    const { user } = renderPage({ c: 'c1' })
    await user.click(await screen.findByRole('button', { name: 'Confirm' }))

    expect(POST).toHaveBeenCalledTimes(1)
    expect(POST).toHaveBeenCalledWith(
      '/api/v1/chat/conversations/{id}/actions/{actionId}/confirm',
      expect.objectContaining({ params: { path: { id: 'c1', actionId: 'a1' } } }),
    )
    expect(screen.getByRole('button', { name: 'Confirm' })).toHaveAttribute('aria-disabled', 'true')
    expect(screen.getByRole('button', { name: 'Decline' })).toHaveAttribute('aria-disabled', 'true')

    backend.details.c1 = detail('c1', [message('1', 'user', 'Reveal the inn'), card('confirmed')])
    release(ok(card('confirmed')))
    expect(await screen.findByText(/Confirmed\. Show "The Inn"/)).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Confirm' })).toBeNull()
    await waitFor(() => expect(screen.getByRole('textbox', { name: 'Your message' })).toHaveFocus())
  })

  it('declines', async () => {
    viewer.scope = DM
    open([message('1', 'user', 'Reveal the inn'), card()])
    POST.mockResolvedValue(ok(card('declined')))
    const { user } = renderPage({ c: 'c1' })
    await user.click(await screen.findByRole('button', { name: 'Decline' }))
    expect(POST).toHaveBeenCalledWith(
      '/api/v1/chat/conversations/{id}/actions/{actionId}/decline',
      expect.anything(),
    )
    expect(await screen.findByText(/Declined\./)).toBeInTheDocument()
  })

  it('says why a confirmed change did not apply', async () => {
    viewer.scope = DM
    open([message('1', 'user', 'x'), card()])
    POST.mockResolvedValue(ok(card('failed', { outcome: 'conflict' })))
    const { user } = renderPage({ c: 'c1' })
    await user.click(await screen.findByRole('button', { name: 'Confirm' }))
    expect(
      await screen.findByText(/Confirmed, but not applied\. The page changed since\./),
    ).toBeInTheDocument()
  })

  it('does not claim a change was not applied when a restart cut it off', async () => {
    viewer.scope = DM
    open([message('1', 'user', 'x'), card('failed', { outcome: 'unknown' })])
    renderPage({ c: 'c1' })
    expect(
      await screen.findByText(
        /Confirmed, result unknown\. The server stopped before it said whether this was applied\. Check the page\./,
      ),
    ).toBeInTheDocument()
    expect(screen.queryByText(/not applied\. /)).toBeNull()
  })

  it('shows the stored state after a 409 (expired)', async () => {
    viewer.scope = DM
    open([message('1', 'user', 'x'), card()])
    POST.mockResolvedValue(fail(409, 'chat_action_expired'))
    const { user } = renderPage({ c: 'c1' })
    const confirm = await screen.findByRole('button', { name: 'Confirm' })
    // The conversation read again after the click holds the stored state.
    backend.details.c1 = detail('c1', [message('1', 'user', 'x'), card('expired', { outcome: 'timeout' })])
    await user.click(confirm)
    expect(await screen.findByText(/Not confirmed in time\./)).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Confirm' })).toBeNull()
  })

  it('treats a pending card as expired once a later question exists', async () => {
    viewer.scope = DM
    open([message('1', 'user', 'x'), card(), message('3', 'user', 'y')])
    renderPage({ c: 'c1' })
    expect(await screen.findByText(/Replaced by a newer message\./)).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Confirm' })).toBeNull()
  })

  it('shows a card from the stream, once, and not again when it is stored', async () => {
    viewer.scope = DM
    open([])
    const stream = controlled()
    send.mockReturnValue(stream.run())
    const { user } = renderPage({ c: 'c1' })
    await user.type(await box(), 'Reveal it{Enter}')
    act(() =>
      stream.push({
        type: 'confirm',
        id: 'a1',
        confirm: {
          state: 'pending',
          tool: 'set_audience',
          description: 'Show it.',
          expiresAt: Date.now() + 1000,
        },
      }),
    )
    expect(await screen.findAllByRole('article')).toHaveLength(1)
    backend.details.c1 = detail('c1', [message('1', 'user', 'Reveal it'), card()])
    act(() => {
      stream.push({ type: 'done', message: message('3', 'assistant', 'Waiting.') })
      stream.end()
    })
    await screen.findByRole('button', { name: 'Send' })
    expect(screen.getAllByRole('article')).toHaveLength(1)
  })
})

describe('Sourcebooks cards (ADR-154)', () => {
  function withCard() {
    viewer.scope = DM
    backend.conversations = [{ id: 'c1', title: 'T', updatedAt: 1 }]
    backend.details.c1 = detail('c1', [
      message('1', 'user', 'Roll on the road table'),
      message('2', 'step', '', { step: { tool: 'ask_sourcebooks', card: { text: 'A roll' } } as never }),
      message('3', 'assistant', 'Rolled.'),
    ])
  }

  it('a roll button of a card sends its command as the next message', async () => {
    withCard()
    send.mockReturnValue(controlled().run())
    const { user } = renderPage({ c: 'c1' })
    await user.click(await screen.findByRole('button', { name: 'Roll again' }))
    await waitFor(() =>
      expect(send).toHaveBeenCalledWith(
        expect.objectContaining({ conversationId: 'c1', message: 'roll again' }),
      ),
    )
  })

  it('focus lands in the composer when a card button starts a turn', async () => {
    withCard()
    send.mockReturnValue(controlled().run())
    const { user } = renderPage({ c: 'c1' })
    await user.click(await screen.findByRole('button', { name: 'Roll again' }))
    await waitFor(() => expect(send).toHaveBeenCalled())
    expect(document.activeElement).toBe(screen.getByRole('textbox'))
  })

  it('the buttons wait while an answer is written', async () => {
    withCard()
    backend.details.c1 = { ...backend.details.c1!, answering: true }
    const { user } = renderPage({ c: 'c1' })
    const roll = await screen.findByRole('button', { name: 'Roll again' })
    expect(roll).toBeDisabled()
    await user.click(roll)
    expect(send).not.toHaveBeenCalled()
  })
})
