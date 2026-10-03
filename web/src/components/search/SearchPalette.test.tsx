import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import type { SearchHit, UniverseView } from '@/api/content'
import { setViewAs } from '@/api/viewer'

import { SearchPalette } from './SearchPalette'

const GET = vi.hoisted(() => vi.fn())
vi.mock('@/api/client', async (original) => {
  const actual = await original<typeof import('@/api/client')>()
  return { ...actual, fetchClient: { ...actual.fetchClient, GET } }
})
const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (original) => ({
  ...(await original<typeof import('@tanstack/react-router')>()),
  useNavigate: () => navigate,
}))

const vale = { id: 'u1', name: 'The Vale' } as UniverseView
const reach = { id: 'u2', name: 'The Reach' } as UniverseView

const titleHit: SearchHit = {
  id: 'p1',
  title: 'Dragonspire',
  slug: 'dragonspire',
  kind: 'site',
  universeId: 'u1',
  summary: 'A tower above the pass.',
}
const textHit: SearchHit = {
  id: 'p2',
  title: 'Old Maren',
  slug: 'old-maren',
  kind: 'character',
  universeId: 'u2',
  snippet: 'she saw the dragon at <b>dawn</b>',
}

type Answer = (query: Record<string, unknown>) => SearchHit[] | Promise<SearchHit[]>
let answer: Answer = () => [titleHit, textHit]

function respond(data: unknown) {
  return Promise.resolve({ data, response: { ok: true, status: 200 } })
}

/** An answer held back until `release` is called. */
function held() {
  let release = () => {}
  const gate = new Promise<void>((resolve) => {
    release = resolve
  })
  return { gate, release }
}

const searches = () => GET.mock.calls.filter(([path]) => path === '/api/v1/search').length

function lastSearch(): { query: Record<string, unknown>; headers: Record<string, string> } {
  const call = GET.mock.calls.filter(([path]) => path === '/api/v1/search').at(-1) as
    [string, { params: { query: Record<string, unknown> }; headers: Record<string, string> }] | undefined
  if (!call) throw new Error('no search was sent')
  return { query: call[1].params.query, headers: call[1].headers }
}

function renderPalette({
  me = { id: 'mira', role: 'player' },
  universes = [vale, reach],
}: { me?: { id: string; role: 'dm' | 'player' }; universes?: UniverseView[] } = {}) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { ...me, username: me.id, displayName: me.id })
  const key = me.role === 'dm' ? 'dm' : me.id
  client.setQueryData(['v', key, 'universes'], universes)
  client.setQueryData(['v', 'as:mira', 'universes'], universes)
  render(
    <QueryClientProvider client={client}>
      <main id="main" tabIndex={-1}>
        <button type="button">Elsewhere</button>
      </main>
      <SearchPalette />
    </QueryClientProvider>,
  )
}

async function openAndType(user: ReturnType<typeof userEvent.setup>, text: string) {
  await user.click(screen.getByRole('button', { name: 'Search…' }))
  const box = await screen.findByRole('combobox', { name: 'Search pages' })
  await user.type(box, text)
  return box
}

describe('SearchPalette', () => {
  beforeEach(() => {
    GET.mockReset()
    navigate.mockReset()
    answer = () => [titleHit, textHit]
    GET.mockImplementation(async (path: string, init: { params: { query: Record<string, unknown> } }) =>
      path === '/api/v1/search' ? respond(await answer(init.params.query)) : respond([]),
    )
  })
  afterEach(() => setViewAs(null))

  it('opens with Ctrl+K anywhere and closes with Esc, returning focus', async () => {
    const user = userEvent.setup()
    renderPalette()
    const elsewhere = screen.getByRole('button', { name: 'Elsewhere' })
    elsewhere.focus()

    await user.keyboard('{Control>}k{/Control}')
    const dialog = await screen.findByRole('dialog', { name: 'Search' })
    const box = within(dialog).getByRole('combobox', { name: 'Search pages' })
    expect(box).toHaveFocus()
    expect(within(dialog).getByText('Find a page by its title or by anything written on it.')).toBeVisible()

    // Pressed again while open, it goes back to the search box with the text selected.
    await user.type(box, 'drag')
    elsewhere.focus()
    await user.keyboard('{Control>}k{/Control}')
    expect(box).toHaveFocus()

    await user.keyboard('{Escape}')
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(elsewhere).toHaveFocus()
  })

  it('has a header button that names its shortcut', () => {
    renderPalette()
    const button = screen.getByRole('button', { name: 'Search…' })
    expect(button).toHaveAttribute('aria-keyshortcuts', 'Control+K')
  })

  it('searches titles and text for the viewer, titles first, with highlighted snippets', async () => {
    const user = userEvent.setup()
    renderPalette()
    await openAndType(user, 'drag')

    const list = await screen.findByRole('listbox', { name: 'Search results' })
    expect(lastSearch().query).toEqual({ q: 'drag', mode: 'full', limit: 20 })
    expect(lastSearch().headers).toEqual({})

    const titles = within(list).getByRole('group', { name: 'Titles' })
    const text = within(list).getByRole('group', { name: 'In the text' })
    expect(within(titles).getByRole('option', { name: /Dragonspire/ })).toHaveTextContent(
      'A tower above the pass.',
    )
    const option = within(text).getByRole('option', { name: /Old Maren/ })
    expect(option).toHaveTextContent('Character · The Reach')

    // The matched word is a <mark>; everything else, markup included, is plain text.
    const marks = option.querySelectorAll('mark')
    expect([...marks].map((mark) => mark.textContent)).toEqual(['dragon'])
    expect(option).toHaveTextContent('she saw the dragon at <b>dawn</b>')
    expect(option.querySelector('b')).toBeNull()
    expect(screen.getByRole('status')).toHaveTextContent('2 pages found')
  })

  it('moves through the results with the arrow keys and opens one with Enter', async () => {
    const user = userEvent.setup()
    renderPalette()
    const box = await openAndType(user, 'drag')
    const options = within(await screen.findByRole('listbox')).getAllByRole('option')
    expect(options).toHaveLength(2)
    expect(box).toHaveAttribute('aria-expanded', 'true')
    expect(box).toHaveAttribute('aria-activedescendant', options[0]?.id)
    expect(options[0]).toHaveAttribute('aria-selected', 'true')

    await user.keyboard('{ArrowDown}')
    expect(box).toHaveAttribute('aria-activedescendant', options[1]?.id)
    expect(options[1]).toHaveAttribute('aria-selected', 'true')
    expect(options[0]).toHaveAttribute('aria-selected', 'false')
    await user.keyboard('{ArrowDown}')
    expect(box).toHaveAttribute('aria-activedescendant', options[0]?.id)
    await user.keyboard('{ArrowUp}')
    expect(box).toHaveAttribute('aria-activedescendant', options[1]?.id)

    await user.keyboard('{Enter}')
    expect(navigate).toHaveBeenCalledWith({
      to: '/p/$pageId/{-$slug}',
      params: { pageId: 'p2', slug: 'old-maren' },
    })
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(document.getElementById('main')).toHaveFocus()
  })

  it('opens only what the current query found, not an earlier answer still on screen', async () => {
    const user = userEvent.setup()
    const dragon = held()
    answer = async (query) => {
      if (query.q !== 'dragon') return [titleHit, textHit]
      await dragon.gate
      return [textHit]
    }
    renderPalette()
    const box = await openAndType(user, 'drag')
    await screen.findByRole('option', { name: /Dragonspire/ })

    // Typing on keeps the earlier list on screen, but Enter waits for the answer to what is typed.
    await user.type(box, 'on')
    await user.keyboard('{Enter}')
    await waitFor(() => expect(lastSearch().query).toMatchObject({ q: 'dragon' }))
    expect(screen.getByRole('option', { name: /Dragonspire/ })).toBeVisible()
    await user.keyboard('{Enter}')
    expect(navigate).not.toHaveBeenCalled()

    dragon.release()
    await waitFor(() => expect(screen.queryByRole('option', { name: /Dragonspire/ })).not.toBeInTheDocument())
    await user.keyboard('{Enter}')
    expect(navigate).toHaveBeenCalledWith({
      to: '/p/$pageId/{-$slug}',
      params: { pageId: 'p2', slug: 'old-maren' },
    })
  })

  it('never shows the answer to another word or other filters while the new one loads', async () => {
    const user = userEvent.setup()
    const later = held()
    answer = async (query) => {
      if (query.q === 'maren' && !query.kind) return [textHit]
      await later.gate
      return []
    }
    renderPalette()
    const box = await openAndType(user, 'maren')
    await screen.findByRole('option', { name: /Old Maren/ })

    // Other filters: the unfiltered hits go while the filtered answer loads.
    const kind = screen.getByRole('combobox', { name: 'Kind of page' })
    await user.selectOptions(kind, 'Regions')
    await waitFor(() => expect(lastSearch().query).toMatchObject({ q: 'maren', kind: 'region' }))
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument()
    expect(screen.getByText('Searching…')).toBeVisible()
    await user.selectOptions(kind, 'All kinds')
    await screen.findByRole('option', { name: /Old Maren/ })

    // Another word, typed straight over the old one: no old hits, before or after it is sent.
    await user.clear(box)
    await user.type(box, 't')
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument()
    await waitFor(() => expect(lastSearch().query).toMatchObject({ q: 't' }))
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument()
    expect(screen.getByText('Searching…')).toBeVisible()
    await user.keyboard('{Enter}')
    expect(navigate).not.toHaveBeenCalled()
    later.release()
  })

  it('opens a result on click', async () => {
    const user = userEvent.setup()
    renderPalette()
    await openAndType(user, 'drag')
    await user.click(await screen.findByRole('option', { name: /Dragonspire/ }))
    expect(navigate).toHaveBeenCalledWith({
      to: '/p/$pageId/{-$slug}',
      params: { pageId: 'p1', slug: 'dragonspire' },
    })
  })

  it('filters by kind and universe', async () => {
    const user = userEvent.setup()
    renderPalette()
    await openAndType(user, 'drag')
    await screen.findByRole('listbox')

    await user.selectOptions(screen.getByRole('combobox', { name: 'Kind of page' }), 'Characters')
    await waitFor(() => expect(lastSearch().query).toMatchObject({ q: 'drag', kind: 'character' }))
    await user.selectOptions(screen.getByRole('combobox', { name: 'Universe' }), 'The Reach')
    await waitFor(() =>
      expect(lastSearch().query).toEqual({
        q: 'drag',
        mode: 'full',
        limit: 20,
        kind: 'character',
        universe: 'u2',
      }),
    )
  })

  it('offers no universe filter and shows no universe names with a single universe', async () => {
    const user = userEvent.setup()
    renderPalette({ universes: [vale] })
    await openAndType(user, 'drag')
    const option = await screen.findByRole('option', { name: /Old Maren/ })
    expect(option).not.toHaveTextContent('The Reach')
    expect(screen.queryByRole('combobox', { name: 'Universe' })).not.toBeInTheDocument()
  })

  it('says when nothing matches, and offers to clear the filters', async () => {
    const user = userEvent.setup()
    answer = (query) => (query.kind ? [] : [titleHit])
    renderPalette()
    await openAndType(user, 'drag')
    await screen.findByRole('listbox')

    await user.selectOptions(screen.getByRole('combobox', { name: 'Kind of page' }), 'Regions')
    const clear = await screen.findByRole('button', { name: 'Clear filters' })
    expect(clear.previousElementSibling).toHaveTextContent('No pages match “drag” with these filters.')
    expect(screen.getByRole('status')).toHaveTextContent('No pages match “drag” with these filters.')
    expect(screen.getByRole('combobox', { name: 'Search pages' })).toHaveAttribute('aria-expanded', 'false')

    await user.click(clear)
    expect(await screen.findByRole('option', { name: /Dragonspire/ })).toBeVisible()
    expect(screen.getByRole('combobox', { name: 'Kind of page' })).toHaveValue('')
    // The button is gone; the reader carries on in the search box.
    expect(screen.getByRole('combobox', { name: 'Search pages' })).toHaveFocus()
  })

  it('says when nothing matches without filters', async () => {
    const user = userEvent.setup()
    answer = () => []
    renderPalette()
    await openAndType(user, 'zzz')
    await waitFor(() =>
      expect(screen.getByRole('status')).toHaveTextContent(
        'No pages match “zzz”. Check the spelling or try another word.',
      ),
    )
    expect(screen.queryByRole('button', { name: 'Clear filters' })).not.toBeInTheDocument()
  })

  it('shows the empty state again, not old results, once the box is cleared', async () => {
    const user = userEvent.setup()
    renderPalette()
    const box = await openAndType(user, 'drag')
    await screen.findByRole('listbox')
    await user.clear(box)
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument()
    expect(screen.getByText('Find a page by its title or by anything written on it.')).toBeVisible()
    expect(box).not.toHaveAttribute('aria-activedescendant')
  })

  it('searches as the player a DM is viewing as', async () => {
    const user = userEvent.setup()
    setViewAs('mira')
    renderPalette({ me: { id: 'gm', role: 'dm' } })
    await openAndType(user, 'drag')
    await screen.findByRole('listbox')
    expect(lastSearch().headers).toEqual({ 'X-View-As': 'mira' })
  })

  it('offers to try again when the search fails', async () => {
    const user = userEvent.setup()
    GET.mockImplementation((path: string) =>
      path === '/api/v1/search'
        ? Promise.resolve({ error: undefined, response: { ok: false, status: 500, statusText: 'Oops' } })
        : respond([]),
    )
    renderPalette()
    const box = await openAndType(user, 'drag')
    const retry = await screen.findByRole('button', { name: 'Try again' })
    expect(retry.previousElementSibling).toHaveTextContent(
      'The search didn’t work. Check your connection and try again.',
    )
    expect(screen.getByRole('status')).toHaveTextContent('The search didn’t work.')

    // A retry that fails again leaves the reader on the button.
    const sent = searches()
    await user.click(retry)
    await waitFor(() => expect(searches()).toBe(sent + 1))
    expect(retry).toHaveFocus()

    // One that works replaces it with the results, and takes the reader back to the search box.
    GET.mockImplementation(() => respond([titleHit]))
    await user.click(retry)
    expect(await screen.findByRole('option', { name: /Dragonspire/ })).toBeVisible()
    expect(box).toHaveFocus()
  })
})
