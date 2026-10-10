import '@/i18n'
import './i18n'

import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { RagLookup } from './api/client'
import { LookupAnswer, type LookupTarget, LookupPanel } from './LookupPanel'
import {
  ashWyrmling,
  entity,
  fail,
  lookupDisambiguation,
  lookupField,
  lookupNotFound,
  lookupStatblock,
  ok,
  renderWithClient,
  STATBLOCK,
} from './testing'

const { GET } = vi.hoisted(() => ({ GET: vi.fn() }))
vi.mock('./api/fetch', () => ({ ragFetch: { GET, POST: vi.fn(), DELETE: vi.fn() } }))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

const ID = ashWyrmling.id

/** Answers lookups by query, and entities by id. */
function serve(lookups: Record<string, RagLookup>) {
  GET.mockImplementation(
    (path: string, options: { params: { query?: { q: string }; path?: { id: string } } }) => {
      if (path === '/api/v1/rag/lookup') {
        const lookup = lookups[options.params.query?.q ?? '']
        return Promise.resolve(lookup ? ok(lookup) : fail(503, 'unavailable'))
      }
      if (path === '/api/v1/rag/entities/{id}') return Promise.resolve(ok(entity))
      return Promise.resolve(fail(404, 'not_found'))
    },
  )
}

function Harness({ initial = null }: { initial?: LookupTarget | null }) {
  const [target, setTarget] = useState<LookupTarget | null>(initial)
  return <LookupPanel ready target={target} onTarget={setTarget} />
}

async function lookUp(q: string, initial: LookupTarget | null = null) {
  const user = userEvent.setup()
  renderWithClient(<Harness initial={initial} />)
  const box = screen.getByRole('searchbox', { name: 'Name or question' })
  if (q) {
    await user.type(box, q)
    await user.click(screen.getByRole('button', { name: 'Look up' }))
  }
  return { user, box }
}

describe('looking something up', () => {
  beforeEach(() => GET.mockReset())

  it('shows a statblock verbatim, with where it comes from', async () => {
    serve({ 'ash wyrmling': lookupStatblock })
    const { user } = await lookUp('ash wyrmling')
    const card = await screen.findByRole('article', { name: 'Ash Wyrmling' })
    expect(GET).toHaveBeenCalledWith('/api/v1/rag/lookup', { params: { query: { q: 'ash wyrmling' } } })
    // The text keeps its lines exactly, in a preformatted block.
    expect(card.querySelector('pre')?.textContent).toBe(STATBLOCK)
    expect(within(card).getByText('Creature')).toBeInTheDocument()
    expect(within(card).getByText('CR 2')).toBeInTheDocument()
    expect(within(card).getByText('[Example Bestiary.pdf p.12]')).toBeInTheDocument()
    expect(within(card).queryByText('Scanned text')).not.toBeInTheDocument()
    // Same name as asked: no hint about how it matched.
    expect(within(card).queryByText(/^Showing/)).not.toBeInTheDocument()

    const foundry = within(card).getByRole('link', { name: 'Download for Foundry' })
    expect(foundry).toHaveAttribute('href', `/api/v1/rag/entities/${ID}/foundry`)
    expect(foundry).toHaveAttribute('download')

    await user.click(within(card).getByRole('button', { name: 'Show source' }))
    const source = within(card).getByRole('img', { name: 'Ash Wyrmling as printed in Example Bestiary.pdf' })
    expect(source).toHaveAttribute('src', `/api/v1/rag/entities/${ID}/source`)
    expect(source).toHaveAttribute('loading', 'lazy')

    await user.click(within(card).getByRole('button', { name: 'Show whole pages' }))
    expect(await screen.findByRole('img', { name: 'Page 12 of Example Bestiary.pdf' })).toHaveAttribute(
      'src',
      `/api/v1/rag/entities/${ID}/source?page=12`,
    )
  })

  it('marks scanned text, text to check, and how a name was matched', async () => {
    serve({
      'ashen wyrm': {
        ...lookupStatblock,
        stage: 'fuzzy',
        resolvedFrom: 'ashen wyrm',
        entity: { ...ashWyrmling, provenance: 'ocrDerived', needsReview: true, exportable: false },
      },
    })
    await lookUp('ashen wyrm')
    const card = await screen.findByRole('article', { name: 'Ash Wyrmling' })
    expect(within(card).getByText('Scanned text')).toBeInTheDocument()
    expect(within(card).getByText('Check against the page')).toBeInTheDocument()
    expect(
      within(card).getByText('Showing Ash Wyrmling for “ashen wyrm” (similar spelling).'),
    ).toBeInTheDocument()
    expect(within(card).queryByRole('link', { name: 'Download for Foundry' })).not.toBeInTheDocument()
  })

  it('answers a field, and opens the whole entry', async () => {
    serve({ 'ash wyrmling swim speed': lookupField })
    const { user } = await lookUp('ash wyrmling swim speed')
    expect(
      await screen.findByText('Ash Wyrmling: the statblock lists no swim speed (Speed 30 ft., fly 60 ft.).'),
    ).toBeInTheDocument()
    expect(screen.getByText('From the entry Ash Wyrmling.')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Show the whole entry' }))
    expect(await screen.findByRole('article', { name: 'Ash Wyrmling' })).toBeInTheDocument()
    expect(GET).toHaveBeenCalledWith('/api/v1/rag/entities/{id}', { params: { path: { id: ID } } })
  })

  it('offers the candidates of an ambiguous name and looks one up', async () => {
    serve({
      ash: lookupDisambiguation,
      'Ash Drake': { ...lookupStatblock, entity: { ...ashWyrmling, name: 'Ash Drake' } },
    })
    const { user, box } = await lookUp('ash')
    const candidates = await screen.findByRole('list', { name: 'Did you mean one of these?' })
    expect(screen.getByText('Several entries match “ash”. Did you mean one of these?')).toBeInTheDocument()
    const drake = within(candidates).getByRole('button', { name: /Ash Drake/ })
    expect(within(drake).getByText('CR 5')).toBeInTheDocument()
    await user.click(drake)
    expect(await screen.findByRole('article', { name: 'Ash Drake' })).toBeInTheDocument()
    expect(box).toHaveValue('Ash Drake')
  })

  it('says when something isn’t in the library, and that the nearest entries aren’t matches', async () => {
    serve({ 'grskvel doombeast': lookupNotFound })
    await lookUp('grskvel doombeast')
    expect(await screen.findByText('Not in your library')).toBeInTheDocument()
    expect(screen.getByText('“grskvel doombeast” is not in your library.')).toBeInTheDocument()
    const nearest = screen.getByRole('list', { name: 'The nearest entries. None of them is a match.' })
    expect(within(nearest).getByRole('button', { name: /Cinder Wisp/ })).toBeInTheDocument()
    expect(within(nearest).getByText('CR 1/2')).toBeInTheDocument()
  })

  it('shows an entry chosen elsewhere (a suggestion’s View entry)', async () => {
    serve({})
    await lookUp('', { kind: 'entity', id: ID })
    expect(await screen.findByRole('article', { name: 'Ash Wyrmling' })).toBeInTheDocument()
  })

  it('shows faceted answers and kinds it doesn’t know as plain text', () => {
    const faceted: RagLookup = {
      ...lookupField,
      kind: 'faceted',
      text: 'Creatures of CR 2 in your library:\n- Ash Wyrmling\n- Cinder Hound',
      entity: null,
    }
    const { unmount } = render(<LookupAnswer lookup={faceted} onTarget={vi.fn()} />)
    expect(screen.getByText(/Creatures of CR 2 in your library:/).textContent).toBe(faceted.text)
    expect(screen.getByText('[Example Bestiary.pdf p.12]')).toBeInTheDocument()
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
    unmount()

    render(
      <LookupAnswer lookup={{ ...lookupNotFound, kind: 'unknown', candidates: [] }} onTarget={vi.fn()} />,
    )
    expect(screen.getByText('“grskvel doombeast” is not in your library.')).toBeInTheDocument()
    expect(screen.queryByText('Not in your library')).not.toBeInTheDocument()
  })
  it('says what went wrong', async () => {
    serve({})
    await lookUp('anything')
    expect(await screen.findByRole('alert')).toHaveTextContent('Sourcebooks isn’t available right now.')
  })
})
