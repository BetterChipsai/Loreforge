/**
 * How often the transcript's entries render. A long conversation holds hundreds of elements and a
 * page dialog per citation, so typing a question or counting the seconds of a wait must not render
 * them again: those counts are exact. Where the entries are given something new (a wait begins or
 * ends, the page hands over another handler) the counts are ceilings, so rendering less stays free.
 * What the entries show is pinned in AskPanel.char.test.tsx.
 */
import '@/i18n'
import './i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, fireEvent, render, screen } from '@testing-library/react'
import { type ComponentProps, createElement, type ReactNode } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import type { RagTurn } from './api/client'
import { AskPanel } from './AskPanel'
import { answerTurn, ok, rollHit, suggestionTurn } from './testing'
import { CONVERSATION_KEY, type StoredEntry, transcriptKey } from './transcript'

/** Renders of what the entries hold: a roll card, a suggestion card, a citation's page dialog. */
const renders = vi.hoisted(() => ({ roll: 0, suggestion: 0, dialog: 0 }))
const POST = vi.hoisted(() => vi.fn())

vi.mock('./api/fetch', () => ({ ragFetch: { GET: vi.fn(), POST, DELETE: vi.fn() } }))
vi.mock('./RollCard', async (original) => {
  const real = await original<typeof import('./RollCard')>()
  return {
    ...real,
    RollCard: (props: ComponentProps<typeof real.RollCard>) => {
      renders.roll += 1
      return createElement(real.RollCard, props)
    },
  }
})
vi.mock('./SuggestionCard', async (original) => {
  const real = await original<typeof import('./SuggestionCard')>()
  return {
    ...real,
    SuggestionCard: (props: ComponentProps<typeof real.SuggestionCard>) => {
      renders.suggestion += 1
      return createElement(real.SuggestionCard, props)
    },
  }
})
vi.mock('./PageDialog', async (original) => {
  const real = await original<typeof import('./PageDialog')>()
  return {
    ...real,
    PageDialog: (props: ComponentProps<typeof real.PageDialog>) => {
      renders.dialog += 1
      return createElement(real.PageDialog, props)
    },
  }
})

const CONVERSATION = '0190f6a8-1c2d-7e3f-8a4b-5c6d7e8f9a0b'
const rollTurn = { ...rollHit, mode: 'roll' } satisfies RagTurn

/** Three citations with a page to show, two suggestions, one roll. */
const TRANSCRIPT: StoredEntry[] = [
  { kind: 'question', text: 'How does Cinder Breath work?' },
  { kind: 'turn', turn: answerTurn },
  { kind: 'question', text: 'Suggest a fiery ambush' },
  { kind: 'turn', turn: suggestionTurn },
  { kind: 'question', text: 'Roll on road encounters' },
  { kind: 'turn', turn: rollTurn },
]

function open(onViewEntry: (id: string) => void = vi.fn()) {
  sessionStorage.setItem(CONVERSATION_KEY, CONVERSATION)
  sessionStorage.setItem(transcriptKey(CONVERSATION), JSON.stringify(TRANSCRIPT))
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  )
  const view = render(<AskPanel ready onViewEntry={onViewEntry} />, { wrapper })
  return { ...view, box: screen.getByRole('textbox') }
}

/** A step may cost fewer renders than it does today, never more. */
function atMost(limit: Partial<typeof renders>) {
  for (const [what, most] of Object.entries(limit)) {
    expect(renders[what as keyof typeof renders], what).toBeLessThanOrEqual(most)
  }
}

describe('rendering the transcript', () => {
  beforeEach(() => {
    sessionStorage.clear()
    POST.mockReset()
    renders.roll = 0
    renders.suggestion = 0
    renders.dialog = 0
  })
  afterEach(() => vi.useRealTimers())

  it('renders each entry once when the conversation opens', () => {
    open()
    // Each is on screen, so each rendered at least once.
    expect(screen.getAllByRole('region', { name: 'Roll on Road Encounters' })).toHaveLength(1)
    expect(screen.getAllByRole('button', { name: 'View entry' })).toHaveLength(2)
    expect(screen.getAllByRole('button', { name: /^Example Bestiary p\./ })).toHaveLength(3)
    atMost({ roll: 1, suggestion: 2, dialog: 3 })
  })

  it('renders no entry again while a question is typed', () => {
    const { box } = open()
    const opened = { ...renders }
    for (let length = 1; length <= 25; length += 1) {
      fireEvent.change(box, { target: { value: 'How far does a wisp fly?'.slice(0, length) } })
    }
    expect(box).toHaveValue('How far does a wisp fly?')
    expect(renders).toEqual(opened)
  })

  it('renders the entries for the wait, not for each of its seconds', async () => {
    vi.useFakeTimers()
    POST.mockImplementation(() => new Promise(() => undefined))
    const { box } = open()
    fireEvent.change(box, { target: { value: 'A slow question' } })
    const opened = { ...renders }
    fireEvent.keyDown(box, { key: 'Enter' })
    // Waiting holds the roll card's buttons: the cards may render once more, the citations don't.
    const waiting = { ...renders }
    atMost({ roll: opened.roll + 1, suggestion: opened.suggestion + 2 })
    expect(waiting.dialog).toBe(opened.dialog)
    expect(screen.getByRole('button', { name: 'Roll again' })).toBeDisabled()

    await act(() => vi.advanceTimersByTimeAsync(5_000))
    expect(screen.getByRole('status')).toHaveTextContent('Thinking… 5 s')
    expect(renders).toEqual(waiting)
  })

  it('leaves an answer’s citations alone when the page renders the panel again', () => {
    const second = vi.fn()
    const { rerender } = open()
    const opened = { ...renders }
    rerender(<AskPanel ready onViewEntry={second} />)
    // The new handler reaches the suggestions; an answer's text and sources are what they were.
    atMost({ roll: opened.roll + 1, suggestion: opened.suggestion + 2 })
    expect(renders.dialog).toBe(opened.dialog)
    fireEvent.click(screen.getAllByRole('button', { name: 'View entry' })[0]!)
    expect(second).toHaveBeenCalledExactlyOnceWith('example-bestiary-a34e3167-creature-ash-wyrmling-p12')
  })

  it('renders only the new entries when an answer arrives', async () => {
    let answer: (value: unknown) => void = () => undefined
    POST.mockReturnValueOnce(new Promise((resolve) => (answer = resolve)))
    const { box } = open()
    fireEvent.change(box, { target: { value: 'Once more' } })
    fireEvent.keyDown(box, { key: 'Enter' })
    const waiting = { ...renders }
    await act(async () => {
      answer(ok(answerTurn))
      await Promise.resolve()
    })
    expect(await screen.findAllByRole('button', { name: /^Example Bestiary p\./ })).toHaveLength(6)
    expect(screen.getByRole('button', { name: 'Roll again' })).toBeEnabled()
    // The wait is over (the cards free their buttons), and the new answer brings its three
    // citations: with one render each, none is left for the three already there.
    atMost({ roll: waiting.roll + 1, suggestion: waiting.suggestion + 2, dialog: waiting.dialog + 3 })
  })
})
