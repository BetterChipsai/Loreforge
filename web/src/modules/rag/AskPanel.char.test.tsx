/**
 * What the Ask tab shows of a conversation already on screen, whatever else happens around it:
 * typing, the wait for an answer, a language switch, a new chat. These pin the transcript itself
 * (its entries, their order and what their buttons do), not how often it renders.
 */
import './i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import type { ReactNode } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import i18n from '@/i18n'

import type { RagTurn } from './api/client'
import { AskPanel } from './AskPanel'
import { answerTurn, fail, ok, rollHit, suggestionTurn } from './testing'
import { CONVERSATION_KEY, type StoredEntry, transcriptKey } from './transcript'

const { POST, DELETE } = vi.hoisted(() => ({ POST: vi.fn(), DELETE: vi.fn() }))
vi.mock('./api/fetch', () => ({ ragFetch: { GET: vi.fn(), POST, DELETE } }))

const CONVERSATION = '0190f6a8-1c2d-7e3f-8a4b-5c6d7e8f9a0b'
const rollTurn = { ...rollHit, mode: 'roll' } satisfies RagTurn

/** One entry of every kind that is remembered, as a reload finds them. */
const TRANSCRIPT: StoredEntry[] = [
  { kind: 'question', text: 'How does Cinder Breath work?' },
  { kind: 'turn', turn: answerTurn },
  { kind: 'question', text: 'Suggest a fiery ambush' },
  { kind: 'turn', turn: suggestionTurn },
  { kind: 'question', text: 'Roll on road encounters' },
  { kind: 'turn', turn: rollTurn },
  { kind: 'question', text: 'And the weather?' },
  { kind: 'cancelled' },
]

const ROLL_CARD =
  'RolledRoad Encounters[Tables/Road Encounters.pdf p.4]Rolling on Road Encounters.' +
  'You rolled 7 on Road Encounters (1d8).7Rolled 1d87A cart with a broken wheel blocks the road.Rolledp.4' +
  'Show source pageRoll againRoll “Night Road Encounters” instead'

const SHOWN = [
  'YouHow does Cinder Breath work?',
  'SourcebooksAn ash wyrmling’s Cinder Breath recharges on a 5 or 6 Example Bestiary p.12. Creatures caught ' +
    'in the cone make a DC 12 Constitution save Example Bestiary p.12–13.\n\nSources:\nExample Bestiary p.12–13',
  'YouSuggest a fiery ambush',
  'SourcebooksTwo creatures from your library fit a fiery ambush for a level 3 party.' +
    'Ash WyrmlingCreatureCR 2[Example Bestiary.pdf p.12]Small dragon, CR 2' +
    'Why it fitsIts Cinder Breath suits an ambush from cover.View entry' +
    'Cinder WispCreatureCR 1/2Check against the page[Example Bestiary.pdf p.14]Tiny elemental, CR 1/2' +
    'Why it fitsSeveral wisps can harry the party.View entry',
  'YouRoll on road encounters',
  `Sourcebooks${ROLL_CARD}`,
  'YouAnd the weather?',
  'Cancelled. The answer may still be written in the background, so your next question may have to wait a moment.',
]

/** The panel on a tab that remembers `entries` of a conversation. */
function open(entries: readonly StoredEntry[] = TRANSCRIPT, onViewEntry: (id: string) => void = vi.fn()) {
  sessionStorage.setItem(CONVERSATION_KEY, CONVERSATION)
  sessionStorage.setItem(transcriptKey(CONVERSATION), JSON.stringify(entries))
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  )
  const view = render(<AskPanel ready onViewEntry={onViewEntry} />, { wrapper })
  return {
    ...view,
    log: screen.getByRole('log'),
    box: screen.getByRole('textbox'),
  }
}

const shown = (log: HTMLElement) => [...log.children].map((entry) => entry.textContent)

const conversations = () =>
  POST.mock.calls.map(([, options]) => (options as { params: { path: { id: string } } }).params.path.id)

const messages = () =>
  POST.mock.calls.map(([, options]) => (options as { body: { message: string } }).body.message)

/** A request that is answered when the test says so. */
function pendingAnswer() {
  let answer: (value: unknown) => void = () => undefined
  POST.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)))
  return (value: unknown) =>
    act(async () => {
      answer(value)
      await Promise.resolve()
    })
}

const rollButtons = (log: HTMLElement) => [
  ...within(log).getAllByRole('button', { name: 'Roll again' }),
  ...within(log).getAllByRole('button', { name: 'Roll “Night Road Encounters” instead' }),
]

describe('a conversation on screen', () => {
  beforeEach(async () => {
    sessionStorage.clear()
    POST.mockReset()
    DELETE.mockReset()
    DELETE.mockResolvedValue(ok(undefined, 204))
    await i18n.changeLanguage('en')
  })
  afterEach(async () => {
    vi.useRealTimers()
    await i18n.changeLanguage('en')
  })

  it('shows every remembered entry, in order', () => {
    const { log } = open()
    expect(shown(log)).toEqual(SHOWN)
    expect(within(log).getAllByRole('button', { name: /^Example Bestiary p\./ })).toHaveLength(3)
    expect(within(log).getByRole('region', { name: 'Roll on Road Encounters' })).toBeInTheDocument()
    expect(screen.queryByRole('status')).not.toBeInTheDocument()
    expect(screen.queryByText(/For example:/)).not.toBeInTheDocument()
    expect(POST).not.toHaveBeenCalled()
  })

  it('stays as it is while a question is typed, an error included', async () => {
    POST.mockResolvedValueOnce(fail(503, 'unavailable'))
    const { log, box } = open()
    await act(async () => {
      fireEvent.click(within(log).getByRole('button', { name: 'Roll again' }))
      await Promise.resolve()
    })
    const unavailable = 'Sourcebooks isn’t available right now. Check the status above, then try again.'
    expect(await within(log).findByRole('alert')).toHaveTextContent(unavailable)
    const before = log.innerHTML
    expect(shown(log)).toEqual([...SHOWN, 'YouRoll again', unavailable])

    for (const value of ['W', 'Wh', 'Who', 'Who ', 'Who lives in the ash?']) {
      fireEvent.change(box, { target: { value } })
      expect(box).toHaveValue(value)
      expect(log.innerHTML).toBe(before)
    }
    expect(screen.getByRole('button', { name: 'Send' })).toBeEnabled()
    for (const button of rollButtons(log)) expect(button).toBeEnabled()
  })

  it('holds its roll buttons while an answer is being written, and frees them after', async () => {
    const answer = pendingAnswer()
    const { log, box } = open()
    for (const button of rollButtons(log)) expect(button).toBeEnabled()

    fireEvent.click(within(log).getByRole('button', { name: 'Roll again' }))
    expect(messages()).toEqual(['roll again'])
    expect(conversations()).toEqual([CONVERSATION])
    expect(shown(log)).toEqual([...SHOWN, 'YouRoll again'])
    expect(screen.getByRole('status')).toHaveTextContent('Thinking…')
    for (const button of rollButtons(log)) expect(button).toBeDisabled()
    // Showing the page asks nothing of the service.
    expect(within(log).getByRole('button', { name: 'Show source page' })).toBeEnabled()
    expect(within(log).getAllByRole('button', { name: 'View entry' })[0]).toBeEnabled()

    // Typing changes nothing about that, and a held button sends nothing.
    fireEvent.change(box, { target: { value: 'Meanwhile' } })
    for (const button of rollButtons(log)) expect(button).toBeDisabled()
    fireEvent.click(within(log).getByRole('button', { name: 'Roll again' }))
    expect(POST).toHaveBeenCalledTimes(1)
    expect(screen.getByRole('button', { name: 'Send' })).toBeDisabled()

    await answer(ok(rollTurn))
    expect(await within(log).findAllByRole('region', { name: 'Roll on Road Encounters' })).toHaveLength(2)
    expect(shown(log)).toEqual([...SHOWN, 'YouRoll again', `Sourcebooks${ROLL_CARD}`])
    expect(screen.queryByRole('status')).not.toBeInTheDocument()
    expect(rollButtons(log)).toHaveLength(4)
    for (const button of rollButtons(log)) expect(button).toBeEnabled()
    expect(box).toHaveValue('Meanwhile')
    expect(screen.getByRole('button', { name: 'Send' })).toBeEnabled()

    // The older card rolls as well as the newer one.
    const next = pendingAnswer()
    fireEvent.click(within(log).getAllByRole('button', { name: 'Roll “Night Road Encounters” instead' })[0]!)
    expect(messages()).toEqual(['roll again', 'roll the second one'])
    expect(shown(log).at(-1)).toBe('YouRoll “Night Road Encounters” instead')
    for (const button of rollButtons(log)) expect(button).toBeDisabled()
    await next(ok(rollTurn))
    for (const button of rollButtons(log)) expect(button).toBeEnabled()
  })

  it('doesn’t change while the seconds of a wait are counted', async () => {
    vi.useFakeTimers()
    POST.mockImplementation(() => new Promise(() => undefined))
    const { log } = open()
    fireEvent.click(within(log).getByRole('button', { name: 'Roll again' }))
    expect(screen.getByRole('status')).toHaveTextContent('Thinking… 0 s')
    const waiting = log.innerHTML

    await act(() => vi.advanceTimersByTimeAsync(4_000))
    expect(screen.getByRole('status')).toHaveTextContent('Thinking… 4 s')
    expect(log.innerHTML).toBe(waiting)
    for (const button of rollButtons(log)) expect(button).toBeDisabled()
  })

  it('follows the interface language', async () => {
    const { log } = open()
    const english = log.innerHTML

    await act(() => i18n.changeLanguage('de'))
    const german = shown(log)
    expect(german[0]).toBe('DuHow does Cinder Breath work?')
    expect(german[1]).toMatch(
      /^QuellenbücherAn ash wyrmling’s Cinder Breath recharges on a 5 or 6 Example Bestiary S\. 12\./,
    )
    expect(german[3]).toContain('Ash WyrmlingKreaturHG 2')
    expect(german[3]).toContain('Warum es passtSeveral wisps can harry the party.Eintrag ansehen')
    expect(german[5]).toContain(
      'Quellseite anzeigenNoch einmal würfelnStattdessen auf „Night Road Encounters“ würfeln',
    )
    expect(german[7]).toMatch(/^Abgebrochen\./)
    expect(within(log).getAllByRole('button', { name: /^Example Bestiary S\. / })[0]).toHaveAttribute(
      'title',
      'S. 12 aus Example Bestiary.pdf anzeigen',
    )
    expect(within(log).getByRole('region', { name: 'Wurf auf Road Encounters' })).toBeInTheDocument()

    await act(() => i18n.changeLanguage('en'))
    expect(log.innerHTML).toBe(english)
    expect(shown(log)).toEqual(SHOWN)
  })

  it('opens an entry with the handler the page gives it now', () => {
    const first = vi.fn()
    const second = vi.fn()
    const { log, rerender } = open(TRANSCRIPT, first)
    const view = () => within(log).getAllByRole('button', { name: 'View entry' })[1]!

    fireEvent.click(view())
    expect(first).toHaveBeenCalledExactlyOnceWith('example-bestiary-a34e3167-creature-cinder-wisp-p14')

    const before = log.innerHTML
    rerender(<AskPanel ready onViewEntry={second} />)
    expect(log.innerHTML).toBe(before)
    fireEvent.click(view())
    expect(second).toHaveBeenCalledExactlyOnceWith('example-bestiary-a34e3167-creature-cinder-wisp-p14')
    expect(first).toHaveBeenCalledTimes(1)
  })

  it('opens the cited page from a remembered answer', () => {
    const { log, box } = open()
    fireEvent.change(box, { target: { value: 'Typing first' } })
    fireEvent.click(within(log).getAllByRole('button', { name: /^Example Bestiary p\./ })[2]!)
    const dialog = screen.getByRole('dialog', { name: 'Example Bestiary.pdf' })
    expect(within(dialog).getByRole('img')).toHaveAttribute(
      'src',
      '/api/v1/rag/books/example-bestiary-a34e3167/source?page=12',
    )
    fireEvent.click(within(dialog).getByRole('button', { name: 'p.13' }))
    expect(within(dialog).getByRole('img')).toHaveAttribute(
      'src',
      '/api/v1/rag/books/example-bestiary-a34e3167/source?page=13',
    )
    // The dialog keeps its page while the question goes on being typed.
    fireEvent.change(box, { target: { value: 'Typing on' } })
    expect(within(screen.getByRole('dialog')).getByRole('img')).toHaveAttribute(
      'src',
      '/api/v1/rag/books/example-bestiary-a34e3167/source?page=13',
    )
  })

  it('is emptied by a new chat; what is asked next belongs to the new conversation', async () => {
    const { log, box } = open()
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'New chat' }))
      await Promise.resolve()
    })
    expect(shown(log)).toEqual([])
    expect(screen.getByText(/For example:/)).toBeInTheDocument()
    expect(DELETE).toHaveBeenCalledWith('/api/v1/rag/conversations/{id}', {
      params: { path: { id: CONVERSATION } },
    })
    const fresh = sessionStorage.getItem(CONVERSATION_KEY)
    expect(fresh).not.toBe(CONVERSATION)

    const first = pendingAnswer()
    fireEvent.change(box, { target: { value: 'roll on road encounters' } })
    fireEvent.keyDown(box, { key: 'Enter' })
    expect(box).toHaveValue('')
    await first(ok(rollTurn))
    const again = await within(log).findByRole('button', { name: 'Roll again' })

    const second = pendingAnswer()
    fireEvent.click(again)
    await second(ok(rollTurn))
    expect(await within(log).findAllByRole('region', { name: 'Roll on Road Encounters' })).toHaveLength(2)
    expect(messages()).toEqual(['roll on road encounters', 'roll again'])
    expect(conversations()).toEqual([fresh, fresh])
    expect(shown(log)).toEqual([
      'Youroll on road encounters',
      `Sourcebooks${ROLL_CARD}`,
      'YouRoll again',
      `Sourcebooks${ROLL_CARD}`,
    ])
  })

  describe('keeping its end in view', () => {
    // jsdom has no scrollIntoView; the panel calls it only where it exists.
    const scrollIntoView = vi.fn()
    beforeEach(() => {
      scrollIntoView.mockReset()
      Object.defineProperty(Element.prototype, 'scrollIntoView', {
        configurable: true,
        value: scrollIntoView,
      })
    })
    afterEach(() => {
      Reflect.deleteProperty(Element.prototype, 'scrollIntoView')
    })

    it('opens a remembered conversation at its end, and follows each new entry', async () => {
      const answer = pendingAnswer()
      const { log, box } = open()
      expect(scrollIntoView).toHaveBeenCalledExactlyOnceWith({ block: 'nearest' })
      expect(scrollIntoView.mock.contexts[0]).toBe(log.nextElementSibling)

      fireEvent.change(box, { target: { value: 'One more' } })
      expect(scrollIntoView).toHaveBeenCalledTimes(1)
      fireEvent.keyDown(box, { key: 'Enter' })
      expect(scrollIntoView).toHaveBeenCalledTimes(2)
      await answer(ok(rollTurn))
      await within(log).findAllByRole('region', { name: 'Roll on Road Encounters' })
      expect(scrollIntoView).toHaveBeenCalledTimes(3)
      expect(scrollIntoView).toHaveBeenLastCalledWith({ block: 'nearest' })
    })

    it('leaves the page where it is for an empty chat, also one just emptied', async () => {
      const { box } = open([])
      fireEvent.change(box, { target: { value: 'Nothing sent yet' } })
      expect(scrollIntoView).not.toHaveBeenCalled()
      cleanup()

      open()
      expect(scrollIntoView).toHaveBeenCalledTimes(1)
      await act(async () => {
        fireEvent.click(screen.getByRole('button', { name: 'New chat' }))
        await Promise.resolve()
      })
      expect(scrollIntoView).toHaveBeenCalledTimes(1)
    })
  })
})
