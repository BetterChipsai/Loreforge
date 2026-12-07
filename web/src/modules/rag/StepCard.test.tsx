import '@/i18n'
import './i18n'

import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { ChatStep } from '@/api/assistant'

import { parseCard } from './parseCard'
import StepCard from './StepCard'
import {
  answerTurn,
  ashWyrmling,
  entity,
  lookupDisambiguation,
  lookupStatblock,
  rollClarify,
  rollHit,
  suggestionTurn,
} from './testing'

const { navigate } = vi.hoisted(() => ({ navigate: vi.fn() }))
vi.mock('@tanstack/react-router', () => ({
  useNavigate: () => navigate,
  Link: ({ to, children }: { to: string; children: ReactNode }) => <a href={to}>{children}</a>,
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

const step = (tool: string, card: unknown): ChatStep => ({ tool, card }) as unknown as ChatStep

function setup(tool: string, card: unknown, busy = false, withSay = true) {
  const onSay = vi.fn()
  const user = userEvent.setup()
  const view = render(<StepCard step={step(tool, card)} onSay={withSay ? onSay : undefined} busy={busy} />)
  return { onSay, user, ...view }
}

beforeEach(() => navigate.mockReset())

describe('a Sourcebooks card in the thread', () => {
  it('renders a cited answer with chips', () => {
    setup('ask_sourcebooks', answerTurn)
    const card = screen.getByRole('region', { name: 'Sourcebooks result' })
    expect(card).toHaveTextContent(answerTurn.mode === 'answer' ? answerTurn.text.slice(0, 20) : '')
  })

  it('renders suggestions and View entry navigates to /sourcebooks?entity=', async () => {
    const { user } = setup('ask_sourcebooks', suggestionTurn)
    const list = screen.getByRole('list', { name: 'Suggestions' })
    await user.click(within(list).getAllByRole('button', { name: 'View entry' })[0]!)
    expect(navigate).toHaveBeenCalledWith({
      to: '/sourcebooks',
      search: { entity: expect.stringMatching(/^[a-z0-9-]+$/) as string },
    })
  })

  it('renders a roll and Roll again calls onSay with "roll again"', async () => {
    const { onSay, user } = setup('ask_sourcebooks', { mode: 'roll', ...rollHit })
    await user.click(screen.getByRole('button', { name: 'Roll again' }))
    expect(onSay).toHaveBeenCalledWith('roll again')
  })

  it('a table pick calls onSay with the pick command', async () => {
    const { onSay, user } = setup('ask_sourcebooks', { mode: 'roll', ...rollClarify })
    const buttons = screen.getAllByRole('button')
    await user.click(buttons[0]!)
    expect(onSay).toHaveBeenCalledTimes(1)
    expect(onSay.mock.calls[0]![0]).toMatch(/^(roll #\d+|I rolled a \d+ on table #\d+|roll .+)$/)
  })

  it('disables the buttons while busy or when nothing can be said', () => {
    const { unmount } = setup('ask_sourcebooks', { mode: 'roll', ...rollHit }, true)
    expect(screen.getByRole('button', { name: 'Roll again' })).toBeDisabled()
    unmount()
    setup('ask_sourcebooks', { mode: 'roll', ...rollHit }, false, false)
    expect(screen.getByRole('button', { name: 'Roll again' })).toBeDisabled()
  })

  it('renders a lookup statblock', () => {
    setup('lookup_rules', lookupStatblock)
    expect(screen.getByRole('article', { name: ashWyrmling.name })).toBeInTheDocument()
  })

  it('renders a disambiguation as links that navigate to a lookup by name', async () => {
    const { user } = setup('lookup_rules', lookupDisambiguation)
    const first = lookupDisambiguation.candidates[0]!
    await user.click(screen.getByRole('button', { name: new RegExp(first.name) }))
    expect(navigate).toHaveBeenCalledWith({ to: '/sourcebooks', search: { q: first.name } })
  })

  it('renders an entity with a View entry button', async () => {
    const { user } = setup('get_rules_entity', entity)
    expect(screen.getByRole('article', { name: ashWyrmling.name })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'View entry' }))
    expect(navigate).toHaveBeenCalledWith({ to: '/sourcebooks', search: { entity: entity.entity.id } })
  })

  it('renders nothing for a card it does not know', () => {
    const { container } = setup('lookup_rules', { v: 2, anything: true })
    expect(container).toBeEmptyDOMElement()
  })

  it('a card with an unknown mode renders nothing', () => {
    expect(parseCard('ask_sourcebooks', { mode: 'dance', text: 'x' })).toBeNull()
    const { container } = setup('ask_sourcebooks', { mode: 'dance', text: 'x' })
    expect(container).toBeEmptyDOMElement()
  })

  it('a card missing required fields renders nothing', () => {
    expect(parseCard('ask_sourcebooks', { mode: 'answer', kind: 'answer' })).toBeNull()
    expect(parseCard('ask_sourcebooks', { mode: 'roll', outcome: 'hit' })).toBeNull()
    expect(parseCard('lookup_rules', { kind: 'statblock' })).toBeNull()
    expect(parseCard('get_rules_entity', { entity: { id: 'x' }, text: 't' })).toBeNull()
    expect(parseCard('lookup_rules', 'text')).toBeNull()
    expect(parseCard('lookup_rules', null)).toBeNull()
    expect(parseCard('search', lookupStatblock)).toBeNull()
  })

  it('a card for the wrong tool renders nothing', () => {
    expect(parseCard('lookup_rules', entity)).toBeNull()
  })

  it('keeps markup in an answer as text', () => {
    setup('ask_sourcebooks', {
      ...answerTurn,
      text: '<img src=x onerror=alert(1)> <b>bold</b>',
      sources: [],
    })
    const card = screen.getByRole('region', { name: 'Sourcebooks result' })
    expect(card).toHaveTextContent('<img src=x onerror=alert(1)> <b>bold</b>')
    expect(card.querySelector('img')).toBeNull()
    expect(card.querySelector('b')).toBeNull()
  })
})
