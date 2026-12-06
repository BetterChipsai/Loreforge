/**
 * The exact markup of two small pieces several views share: the “Not in your library” box (Ask and
 * Look up) and the frame around a page image (roll card, entry, page dialog).
 */
import '@/i18n'
import './i18n'

import { fireEvent, render, screen, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { RagTurn } from './api/client'
import { AskPanel } from './AskPanel'
import { EntityCard } from './EntityCard'
import { LookupAnswer } from './LookupPanel'
import { PageDialog } from './PageDialog'
import { RollCard } from './RollCard'
import { entity, lookupNotFound, renderWithClient, rollHit, suggestionTurn } from './testing'
import { CONVERSATION_KEY, type StoredEntry, transcriptKey } from './transcript'

vi.mock('./api/fetch', () => ({ ragFetch: { GET: vi.fn(), POST: vi.fn(), DELETE: vi.fn() } }))

const BOX = 'flex flex-col gap-1 rounded-sm border border-line-strong px-3 py-2'
const HEADING = 'flex items-center gap-1.5 text-sm font-medium'
/** The icon's own classes; the library adds its `lucide…` ones, `lucide-search-x` for this icon. */
const ICON = ['size-4', 'shrink-0', 'text-muted']

/** Checks a box by its heading; gives back the heading's markup and the box's second child. */
function box(heading: HTMLElement) {
  expect(heading.tagName).toBe('P')
  expect(heading.className).toBe(HEADING)
  expect(heading.childNodes).toHaveLength(2)
  const icon = heading.firstElementChild!
  expect(icon.tagName).toBe('svg')
  expect(icon).toHaveClass('lucide-search-x')
  expect([...icon.classList].filter((name) => !name.startsWith('lucide'))).toEqual(ICON)
  expect(icon).toHaveAttribute('aria-hidden', 'true')
  expect(heading.lastChild?.textContent).toBe('Not in your library')
  const frame = heading.parentElement!
  expect(frame.tagName).toBe('DIV')
  expect(frame.className).toBe(BOX)
  expect(frame.children).toHaveLength(2)
  expect(frame.firstElementChild).toBe(heading)
  return { markup: heading.outerHTML, body: frame.children[1]!, frame }
}

describe('the “Not in your library” box', () => {
  beforeEach(() => sessionStorage.clear())

  it('is the same box in an answer, a suggestion and a lookup', () => {
    const conversation = '0190f6a8-1c2d-7e3f-8a4b-5c6d7e8f9a0b'
    const answer: RagTurn = {
      mode: 'answer',
      kind: 'notFound',
      text: 'Your library says nothing about lantern moths [Example Bestiary.pdf p.12].',
      sources: [],
    }
    const suggestion: RagTurn = {
      mode: 'suggestion',
      kind: 'notFound',
      reply: 'Nothing in your books fits.',
      queryUsed: 'moth',
      suggestions: suggestionTurn.mode === 'suggestion' ? suggestionTurn.suggestions : [],
      roll: null,
    }
    const entries: StoredEntry[] = [
      { kind: 'question', text: 'Lantern moths?' },
      { kind: 'turn', turn: answer },
      { kind: 'question', text: 'Suggest a moth' },
      { kind: 'turn', turn: suggestion },
    ]
    sessionStorage.setItem(CONVERSATION_KEY, conversation)
    sessionStorage.setItem(transcriptKey(conversation), JSON.stringify(entries))
    const ask = renderWithClient(<AskPanel ready onViewEntry={vi.fn()} />)
    const [inAnswer, inSuggestion] = screen.getAllByText('Not in your library').map(box)
    ask.unmount()

    expect(inAnswer!.body.outerHTML).toBe(
      '<p class="break-words whitespace-pre-wrap text-muted">Your library says nothing about lantern moths ' +
        '<span class="mx-0.5 inline-flex items-baseline rounded-sm border px-1.5 text-sm whitespace-normal ' +
        'border-line text-muted" title="This page can’t be shown.">Example Bestiary p.12</span>.</p>',
    )
    expect(inSuggestion!.body.outerHTML).toBe(
      '<p class="whitespace-pre-wrap text-muted">Nothing in your books fits.</p>',
    )
    // The suggestions follow the box, not inside it.
    expect(inSuggestion!.frame.parentElement!.className).toBe('flex flex-col gap-3')
    expect(inSuggestion!.frame.nextElementSibling).toHaveAttribute('aria-label', 'Suggestions')

    render(<LookupAnswer lookup={lookupNotFound} onTarget={vi.fn()} />)
    const inLookup = box(screen.getByText('Not in your library'))
    expect(inLookup.body.outerHTML).toBe(
      '<p class="whitespace-pre-wrap text-muted">“grskvel doombeast” is not in your library.</p>',
    )
    expect(inLookup.frame.parentElement!.className).toBe('flex flex-col gap-3')
    expect(inLookup.frame.parentElement!.children).toHaveLength(2)
    expect(
      within(inLookup.frame.nextElementSibling as HTMLElement).getByRole('list', {
        name: 'The nearest entries. None of them is a match.',
      }),
    ).toBeInTheDocument()

    expect(inSuggestion!.markup).toBe(inAnswer!.markup)
    expect(inLookup.markup).toBe(inAnswer!.markup)
  })

  it('stands alone in a lookup without near entries', () => {
    render(<LookupAnswer lookup={{ ...lookupNotFound, candidates: [] }} onTarget={vi.fn()} />)
    const { frame } = box(screen.getByText('Not in your library'))
    expect(frame.parentElement!.children).toHaveLength(1)
  })
})

describe('the frame of a page image', () => {
  const FRAME = 'flex flex-col gap-2'
  const IMAGE = 'h-auto max-w-full rounded-sm border border-line bg-white'

  function frameOf(image: HTMLElement) {
    const frame = image.parentElement!
    expect(frame.tagName).toBe('DIV')
    expect(frame.className).toBe(FRAME)
    expect(frame.lastElementChild).toBe(image)
    return frame
  }

  it('wraps a roll’s source page, through loading and loaded', () => {
    render(<RollCard roll={rollHit} onSay={vi.fn()} />)
    fireEvent.click(screen.getByRole('button', { name: 'Show source page' }))
    const image = screen.getByRole('img', { name: 'The page of Road Encounters' })
    const frame = frameOf(image)
    expect(image.className).toBe(IMAGE)
    expect(frame.children).toHaveLength(2)
    expect(frame.firstElementChild!.outerHTML).toBe('<p class="text-sm text-muted">Loading the page…</p>')

    fireEvent.load(image)
    expect(frame.className).toBe(FRAME)
    expect(frame.children).toHaveLength(1)
    expect(image.className).toBe(IMAGE)
  })

  it('wraps an entry’s source, and says when it can’t be loaded', () => {
    render(<EntityCard entity={entity.entity} text={entity.text} citation={entity.citation} />)
    fireEvent.click(screen.getByRole('button', { name: 'Show source' }))
    const image = screen.getByRole('img', { name: 'Ash Wyrmling as printed in Example Bestiary.pdf' })
    const frame = frameOf(image)
    expect(image.className).toBe(IMAGE)

    fireEvent.error(image)
    expect(frame.className).toBe(FRAME)
    expect(frame.children).toHaveLength(2)
    expect(frame.firstElementChild!.className).toBe('flex items-start gap-1.5 text-sm text-wax')
    expect(frame.firstElementChild).toHaveTextContent('The page couldn’t be loaded.')
    expect(image.className).toBe(`${IMAGE} hidden`)
  })

  it('wraps a page in the page dialog, sized to fit it', () => {
    render(
      <PageDialog
        open
        onOpenChange={vi.fn()}
        book="Example Bestiary.pdf"
        pages={[{ page: 12, src: '/api/v1/rag/books/example-bestiary-a34e3167/source?page=12' }]}
      />,
    )
    const image = screen.getByRole('img', { name: 'Page 12 of Example Bestiary.pdf' })
    frameOf(image)
    expect(image.className).toBe(`${IMAGE} max-h-[65dvh] w-auto object-contain`)
  })
})
