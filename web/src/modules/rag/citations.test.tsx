import '@/i18n'
import './i18n'

import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'

import type { RagSource } from './api/client'
import { bookIdFor, type Citation, parseCitations, parsePages } from './citations'
import { CitedText } from './CitedText'
import { answerTurn } from './testing'

const citations = (text: string): Citation[] =>
  parseCitations(text).flatMap((segment) => (segment.type === 'citation' ? [segment.citation] : []))

const SOURCES = answerTurn.mode === 'answer' ? answerTurn.sources : []

describe('citation markers', () => {
  it('finds a single page', () => {
    expect(parseCitations('Breath recharges [Example Bestiary.pdf p.12].')).toEqual([
      { type: 'text', text: 'Breath recharges ' },
      {
        type: 'citation',
        citation: {
          raw: '[Example Bestiary.pdf p.12]',
          pdf: 'Example Bestiary.pdf',
          pagesText: '12',
          pages: [12],
        },
      },
      { type: 'text', text: '.' },
    ])
  })

  it('reads ranges, lists and books in folders', () => {
    expect(citations('see [Folder/Book.pdf p.12–13, 15]')).toEqual([
      {
        raw: '[Folder/Book.pdf p.12–13, 15]',
        pdf: 'Folder/Book.pdf',
        pagesText: '12–13, 15',
        pages: [12, 13, 15],
      },
    ])
    expect(citations('[Tables/Road Encounters.PDF p.4-5]')[0]?.pages).toEqual([4, 5])
    expect(citations('[a.pdf p.9–7]')[0]?.pages).toEqual([7, 8, 9])
    // A long range offers its first pages only.
    expect(citations('[a.pdf p.1–500]')[0]?.pages).toHaveLength(30)
  })

  it('keeps a citation without a known page, without pages', () => {
    expect(citations('[book.pdf p.?]')).toEqual([
      { raw: '[book.pdf p.?]', pdf: 'book.pdf', pagesText: '?', pages: [] },
    ])
    expect(parsePages('12, ?')).toEqual([12])
  })

  it('leaves text without markers, and things that only look like them, as text', () => {
    expect(parseCitations('No citations here.')).toEqual([{ type: 'text', text: 'No citations here.' }])
    expect(parseCitations('')).toEqual([])
    for (const text of ['[book.pdf p.twelve]', '[book.txt p.3]', '[book.pdf]', '[book.pdf\np.3]']) {
      expect(parseCitations(text)).toEqual([{ type: 'text', text }])
    }
  })

  it('finds the book a citation points at in the answer’s sources', () => {
    const [first] = citations('[Example Bestiary.pdf p.13]')
    expect(bookIdFor(first!, SOURCES)).toBe('example-bestiary-a34e3167')
    const [other] = citations('[example bestiary.PDF p.40]')
    expect(bookIdFor(other!, SOURCES)).toBe('example-bestiary-a34e3167')
    const [unknown] = citations('[Another Book.pdf p.2]')
    expect(bookIdFor(unknown!, SOURCES)).toBeUndefined()
  })
})

describe('an answer with citations', () => {
  it('renders citation chips that open the cited page', async () => {
    const user = userEvent.setup()
    const text = answerTurn.mode === 'answer' ? answerTurn.text : ''
    const { container } = render(<CitedText text={text} sources={SOURCES} />)
    expect(container.textContent).toContain('An ash wyrmling’s Cinder Breath recharges on a 5 or 6')
    const chips = screen.getAllByRole('button', { name: /^Example Bestiary p\./ })
    expect(chips.map((chip) => chip.textContent)).toEqual([
      'Example Bestiary p.12',
      'Example Bestiary p.12–13',
      'Example Bestiary p.12–13',
    ])

    await user.click(chips[1]!)
    const dialog = await screen.findByRole('dialog', { name: 'Example Bestiary.pdf' })
    expect(within(dialog).getByRole('img', { name: 'Page 12 of Example Bestiary.pdf' })).toHaveAttribute(
      'src',
      '/api/v1/rag/books/example-bestiary-a34e3167/source?page=12',
    )
    await user.click(within(dialog).getByRole('button', { name: 'p.13' }))
    expect(within(dialog).getByRole('img', { name: 'Page 13 of Example Bestiary.pdf' })).toHaveAttribute(
      'src',
      '/api/v1/rag/books/example-bestiary-a34e3167/source?page=13',
    )
  })

  it('shows a citation the sources don’t cover as a plain label', () => {
    render(<CitedText text="Somewhere [Another Book.pdf p.3] and [book.pdf p.?]." sources={SOURCES} />)
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
    expect(screen.getByText('Another Book p.3')).toBeInTheDocument()
    expect(screen.getByText('book p.?')).toBeInTheDocument()
  })

  it('keeps markup in the text literal, inside a marker too', () => {
    const injected = '<img src=x onerror=alert(1)>'
    const sources: RagSource[] = [
      { citation: '', sourcePdf: `${injected}.pdf`, bookId: 'evil-book', page: 3 },
    ]
    const { container } = render(
      <CitedText text={`Look: ${injected} and [${injected}.pdf p.3] <b>bold</b>`} sources={sources} />,
    )
    expect(container.querySelector('img')).toBeNull()
    expect(container.querySelector('b')).toBeNull()
    expect(container.textContent).toContain(`Look: ${injected} and `)
    expect(container.textContent).toContain('<b>bold</b>')
    // The marker is a chip whose label is the text itself.
    expect(screen.getByRole('button', { name: `${injected} p.3` })).toBeInTheDocument()
  })
})
