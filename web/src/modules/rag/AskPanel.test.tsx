import '@/i18n'
import './i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { type Me, meQueryOptions } from '@/api/session'

import type { RagTurn } from './api/client'
import { AskPanel } from './AskPanel'
import { answerTurn, fail, ok, renderWithClient, rollClarify, rollHit, suggestionTurn } from './testing'
import { OWNER_KEY, transcriptKey } from './transcript'
import { CONVERSATION_KEY } from './useChat'

const { POST, DELETE } = vi.hoisted(() => ({ POST: vi.fn(), DELETE: vi.fn() }))
vi.mock('./api/fetch', () => ({ ragFetch: { GET: vi.fn(), POST, DELETE } }))

const MESSAGES = '/api/v1/rag/conversations/{id}/messages'

/** A request that only ends when it is aborted, like a long answer being cancelled. */
function hangUntilAborted(_path: string, options: { signal?: AbortSignal }) {
  return new Promise((_resolve, reject) => {
    options.signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')))
  })
}

function setup({ ready = true } = {}) {
  const onViewEntry = vi.fn()
  const user = userEvent.setup()
  renderWithClient(<AskPanel ready={ready} onViewEntry={onViewEntry} />)
  const box = screen.getByRole('textbox', { name: 'Your question' })
  return { user, box, onViewEntry }
}

const sentMessages = () =>
  POST.mock.calls.map(([, options]) => (options as { body: { message: string } }).body.message)

const conversationOf = (call: unknown[]) => (call[1] as { params: { path: { id: string } } }).params.path.id

describe('asking the library', () => {
  beforeEach(() => {
    sessionStorage.clear()
    POST.mockReset()
    DELETE.mockReset()
    DELETE.mockResolvedValue(ok(undefined, 204))
  })
  afterEach(() => vi.useRealTimers())

  it('sends with Enter and shows the answer with its citations', async () => {
    let answer: (value: unknown) => void = () => undefined
    POST.mockReturnValue(new Promise((resolve) => (answer = resolve)))
    const { user, box } = setup()

    await user.type(box, 'How does Cinder Breath work?{Enter}')
    expect(POST).toHaveBeenCalledTimes(1)
    const conversation = conversationOf(POST.mock.calls[0]!)
    expect(POST).toHaveBeenCalledWith(
      MESSAGES,
      expect.objectContaining({
        params: { path: { id: conversation } },
        body: { message: 'How does Cinder Breath work?' },
      }),
    )
    // The conversation lives on in this tab.
    expect(sessionStorage.getItem(CONVERSATION_KEY)).toBe(conversation)
    expect(box).toHaveValue('')
    const log = screen.getByRole('log', { name: 'Conversation' })
    expect(within(log).getByText('How does Cinder Breath work?')).toBeInTheDocument()
    expect(screen.getByRole('status')).toHaveTextContent('Thinking…')
    expect(screen.getByRole('button', { name: 'Send' })).toBeDisabled()

    await act(async () => {
      answer(ok(answerTurn))
      await Promise.resolve()
    })
    expect(await within(log).findByText(/Cinder Breath recharges on a 5 or 6/)).toBeInTheDocument()
    expect(within(log).getAllByRole('button', { name: /^Example Bestiary p\./ })).toHaveLength(3)
    expect(screen.queryByText('Thinking…')).not.toBeInTheDocument()
  })

  it('starts a new line with Shift+Enter instead of sending', async () => {
    const { user, box } = setup()
    await user.type(box, 'First line{Shift>}{Enter}{/Shift}second line')
    expect(box).toHaveValue('First line\nsecond line')
    expect(POST).not.toHaveBeenCalled()
  })

  it('counts the seconds while it thinks, and cancels', async () => {
    vi.useFakeTimers()
    POST.mockImplementation(hangUntilAborted)
    const { box } = setup()
    fireEvent.change(box, { target: { value: 'Suggest a long answer' } })
    fireEvent.keyDown(box, { key: 'Enter' })
    expect(screen.getByRole('status')).toHaveTextContent('Thinking… 0 s')
    await act(() => vi.advanceTimersByTimeAsync(3_000))
    expect(screen.getByRole('status')).toHaveTextContent('Thinking… 3 s')

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
      await Promise.resolve()
    })
    expect(screen.getByText(/^Cancelled\./)).toBeInTheDocument()
    expect(screen.queryByRole('status')).not.toBeInTheDocument()
    expect(screen.getByText('Suggest a long answer')).toBeInTheDocument()
  })

  it('says so when another answer is still being written', async () => {
    POST.mockResolvedValue(fail(429, 'busy'))
    const { user, box } = setup()
    await user.type(box, 'Roll on road encounters{Enter}')
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'Another answer is still being written. Wait for it to finish, then send your question again.',
    )
    // The question can be sent again.
    await user.type(box, 'Again{Enter}')
    expect(POST).toHaveBeenCalledTimes(2)
  })

  it('shows other errors with the module’s wording', async () => {
    POST.mockResolvedValue(fail(503, 'unavailable'))
    const { user, box } = setup()
    await user.type(box, 'Anything{Enter}')
    expect(await screen.findByRole('alert')).toHaveTextContent('Sourcebooks isn’t available right now.')
  })

  it('starts a new chat: the old one is forgotten on the server', async () => {
    POST.mockResolvedValue(ok(answerTurn))
    const { user, box } = setup()
    await user.type(box, 'First question{Enter}')
    await screen.findByText(/Cinder Breath/)
    const first = conversationOf(POST.mock.calls[0]!)

    await user.click(screen.getByRole('button', { name: 'New chat' }))
    expect(DELETE).toHaveBeenCalledWith('/api/v1/rag/conversations/{id}', { params: { path: { id: first } } })
    expect(screen.queryByText('First question')).not.toBeInTheDocument()
    const second = sessionStorage.getItem(CONVERSATION_KEY)
    expect(second).not.toBe(first)

    await user.type(box, 'Second question{Enter}')
    await screen.findByText(/Cinder Breath/)
    expect(conversationOf(POST.mock.calls[1]!)).toBe(second)
  })

  it('a new chat drops an answer still being written', async () => {
    POST.mockImplementationOnce(hangUntilAborted)
    const { user, box } = setup()
    await user.type(box, 'Slow question{Enter}')
    await user.click(screen.getByRole('button', { name: 'New chat' }))
    expect(screen.queryByRole('status')).not.toBeInTheDocument()
    expect(screen.queryByText(/^Cancelled\./)).not.toBeInTheDocument()
    expect(screen.queryByText('Slow question')).not.toBeInTheDocument()
  })

  it('goes on with the conversation of this tab after a reload', async () => {
    const id = '0190f6a8-1c2d-7e3f-8a4b-5c6d7e8f9a0b'
    sessionStorage.setItem(CONVERSATION_KEY, id)
    POST.mockResolvedValue(ok(answerTurn))
    const { user, box } = setup()
    await user.type(box, 'Still there?{Enter}')
    expect(conversationOf(POST.mock.calls[0]!)).toBe(id)
  })

  it('shows suggestions; View entry opens the entry', async () => {
    POST.mockResolvedValue(ok(suggestionTurn))
    const { user, box, onViewEntry } = setup()
    await user.type(box, 'Suggest a fiery ambush{Enter}')
    const list = await screen.findByRole('list', { name: 'Suggestions' })
    expect(
      screen.getByText('Two creatures from your library fit a fiery ambush for a level 3 party.'),
    ).toBeInTheDocument()
    const wisp = within(list).getByRole('article', { name: 'Cinder Wisp' })
    expect(within(wisp).getByText('CR 1/2')).toBeInTheDocument()
    expect(within(wisp).getByText('Check against the page')).toBeInTheDocument()
    expect(within(wisp).getByText('Several wisps can harry the party.')).toBeInTheDocument()
    await user.click(within(wisp).getByRole('button', { name: 'View entry' }))
    expect(onViewEntry).toHaveBeenCalledWith('example-bestiary-a34e3167-creature-cinder-wisp-p14')
  })

  it('rolls again from a roll card, showing the button’s wording as the question', async () => {
    POST.mockResolvedValue(ok({ ...rollHit, mode: 'roll' } satisfies RagTurn))
    const { user, box } = setup()
    await user.type(box, 'roll on road encounters{Enter}')
    await user.click(await screen.findByRole('button', { name: 'Roll again' }))
    expect(sentMessages()).toEqual(['roll on road encounters', 'roll again'])
    const log = screen.getByRole('log')
    expect(await within(log).findAllByRole('region', { name: 'Roll on Road Encounters' })).toHaveLength(2)
    expect(within(log).getByText('Roll again', { selector: 'p' })).toBeInTheDocument()
  })

  it('picks a table when the service asks which one', async () => {
    POST.mockResolvedValueOnce(ok({ ...rollClarify, mode: 'roll' } satisfies RagTurn))
    POST.mockResolvedValueOnce(ok({ ...rollHit, mode: 'roll' } satisfies RagTurn))
    const { user, box } = setup()
    await user.type(box, 'which encounter table{Enter}')
    await user.click(await screen.findByRole('button', { name: /2\. Night Road Encounters/ }))
    expect(sentMessages()).toEqual(['which encounter table', 'roll #2'])
    expect(screen.getByText('Roll on “Night Road Encounters”')).toBeInTheDocument()
    expect(await screen.findByText('You rolled 7 on Road Encounters (1d8).')).toBeInTheDocument()
  })

  it('marks an answer that isn’t in the library', async () => {
    POST.mockResolvedValue(
      ok({ mode: 'answer', kind: 'notFound', text: 'Your library says nothing about flumphs.', sources: [] }),
    )
    const { user, box } = setup()
    await user.type(box, 'flumphs?{Enter}')
    expect(await screen.findByText('Not in your library')).toBeInTheDocument()
    expect(screen.getByText('Your library says nothing about flumphs.')).toBeInTheDocument()
  })

  it('waits for the library to be ready', () => {
    const { box } = setup({ ready: false })
    expect(box).toBeDisabled()
    expect(screen.getByText('This works once the library has loaded.')).toBeInTheDocument()
  })
})

describe('the remembered conversation', () => {
  const ME = '0190f6a8-0000-7000-8000-00000000d001'

  beforeEach(() => {
    sessionStorage.clear()
    POST.mockReset()
    DELETE.mockReset()
    DELETE.mockResolvedValue(ok(undefined, 204))
  })
  afterEach(() => vi.restoreAllMocks())

  /** The panel for the signed-in DM `me`, as the app renders it (the account is known). */
  function open(me: string = ME) {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    client.setQueryData(meQueryOptions.queryKey, { id: me, role: 'dm' } as Me)
    const user = userEvent.setup()
    const view = render(
      <QueryClientProvider client={client}>
        <AskPanel ready onViewEntry={vi.fn()} />
      </QueryClientProvider>,
    )
    return { user, box: screen.getByRole('textbox', { name: 'Your question' }), ...view }
  }

  const stored = (conversation: string) => sessionStorage.getItem(transcriptKey(conversation))

  it('is still there after leaving the page and coming back', async () => {
    POST.mockResolvedValue(ok(answerTurn))
    const first = open()
    await first.user.type(first.box, 'How does Cinder Breath work?{Enter}')
    await screen.findByText(/Cinder Breath recharges on a 5 or 6/)
    const conversation = conversationOf(POST.mock.calls[0]!)
    expect(stored(conversation)).toContain('How does Cinder Breath work?')
    first.unmount()

    open()
    const log = screen.getByRole('log', { name: 'Conversation' })
    expect(within(log).getByText('How does Cinder Breath work?')).toBeInTheDocument()
    expect(within(log).getByText(/Cinder Breath recharges on a 5 or 6/)).toBeInTheDocument()
    expect(within(log).getAllByRole('button', { name: /^Example Bestiary p\./ })).toHaveLength(3)
    // Nothing is asked again; the next question goes on in the same conversation.
    expect(POST).toHaveBeenCalledTimes(1)
    expect(screen.queryByText(/For example:/)).not.toBeInTheDocument()
  })

  it('shows a question left while its answer was being written as cancelled', async () => {
    POST.mockImplementation(hangUntilAborted)
    const first = open()
    await first.user.type(first.box, 'Slow question{Enter}')
    first.unmount()

    open()
    expect(screen.getByText('Slow question')).toBeInTheDocument()
    expect(screen.getByText(/^Cancelled\./)).toBeInTheDocument()
    expect(screen.queryByText('Thinking…')).not.toBeInTheDocument()
  })

  it('is forgotten by a new chat', async () => {
    POST.mockResolvedValue(ok(answerTurn))
    const first = open()
    await first.user.type(first.box, 'First question{Enter}')
    await screen.findByText(/Cinder Breath/)
    const conversation = conversationOf(POST.mock.calls[0]!)
    await first.user.click(screen.getByRole('button', { name: 'New chat' }))
    expect(stored(conversation)).toBeNull()
    first.unmount()

    open()
    expect(screen.queryByText('First question')).not.toBeInTheDocument()
    expect(screen.getByText(/For example:/)).toBeInTheDocument()
  })

  it('keeps errors out of what is remembered', async () => {
    POST.mockResolvedValueOnce(fail(503, 'unavailable'))
    const first = open()
    await first.user.type(first.box, 'Anything{Enter}')
    await screen.findByRole('alert')
    first.unmount()

    open()
    expect(screen.getByText('Anything')).toBeInTheDocument()
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
  })

  it('never shows another account’s conversation', () => {
    const theirs = '0190f6a8-1c2d-7e3f-8a4b-5c6d7e8f9a0b'
    sessionStorage.setItem(OWNER_KEY, '0190f6a8-0000-7000-8000-00000000d002')
    sessionStorage.setItem(CONVERSATION_KEY, theirs)
    sessionStorage.setItem(transcriptKey(theirs), JSON.stringify([{ kind: 'question', text: 'Their plans' }]))

    open()
    expect(screen.queryByText('Their plans')).not.toBeInTheDocument()
    expect(stored(theirs)).toBeNull()
    expect(sessionStorage.getItem(CONVERSATION_KEY)).not.toBe(theirs)
    expect(sessionStorage.getItem(OWNER_KEY)).toBe(ME)
  })

  it('ignores a remembered transcript it can’t read', () => {
    const id = '0190f6a8-1c2d-7e3f-8a4b-5c6d7e8f9a0b'
    sessionStorage.setItem(CONVERSATION_KEY, id)
    sessionStorage.setItem(transcriptKey(id), JSON.stringify([{ kind: 'turn', turn: { mode: 'roll' } }]))
    open()
    expect(screen.getByText(/For example:/)).toBeInTheDocument()
  })

  it('works when the browser keeps nothing', async () => {
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new DOMException('The quota has been exceeded.', 'QuotaExceededError')
    })
    POST.mockResolvedValue(ok(answerTurn))
    const { user, box } = open()
    await user.type(box, 'Still answered?{Enter}')
    expect(await screen.findByText(/Cinder Breath recharges on a 5 or 6/)).toBeInTheDocument()
  })
})
