import '@/i18n'
import './i18n'

import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import type { RagRoll, RagRollOutcome } from './api/client'
import { RollCard } from './RollCard'
import { rollClarify, rollHit } from './testing'

const SOURCE = '/api/v1/rag/entities/tables-road-encounters-78c20092-table-road-encounters-p4/source?page=4'

function setup(roll: RagRoll, disabled = false) {
  const onSay = vi.fn()
  const user = userEvent.setup()
  render(<RollCard roll={roll} onSay={onSay} disabled={disabled} />)
  return { onSay, user }
}

describe('a roll on a table', () => {
  it('shows a hit: the table, the dice, the value and the row verbatim', async () => {
    const { onSay, user } = setup(rollHit)
    const card = screen.getByRole('region', { name: 'Roll on Road Encounters' })
    expect(within(card).getByText('Rolling on Road Encounters.')).toBeInTheDocument()
    expect(within(card).getByText('You rolled 7 on Road Encounters (1d8).')).toBeInTheDocument()
    expect(within(card).getByText('7', { selector: '.text-2xl' })).toBeInTheDocument()
    expect(within(card).getByText('Rolled 1d8')).toBeInTheDocument()
    const row = within(card).getByText('A cart with a broken wheel blocks the road.').closest('li')!
    expect(within(row).getByText('Rolled')).toBeInTheDocument()
    expect(within(row).getByText('p.4')).toBeInTheDocument()
    expect(within(card).getByText('[Tables/Road Encounters.pdf p.4]')).toBeInTheDocument()

    await user.click(within(card).getByRole('button', { name: 'Roll again' }))
    expect(onSay).toHaveBeenLastCalledWith('roll again', 'Roll again')
    await user.click(within(card).getByRole('button', { name: 'Roll “Night Road Encounters” instead' }))
    expect(onSay).toHaveBeenLastCalledWith('roll the second one', 'Roll “Night Road Encounters” instead')
  })

  it('shows the source page on request', async () => {
    const { user } = setup(rollHit)
    expect(screen.queryByRole('img')).not.toBeInTheDocument()
    const toggle = screen.getByRole('button', { name: 'Show source page' })
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    await user.click(toggle)
    expect(screen.getByRole('img', { name: 'The page of Road Encounters' })).toHaveAttribute('src', SOURCE)
    await user.click(screen.getByRole('button', { name: 'Hide source page' }))
    expect(screen.queryByRole('img')).not.toBeInTheDocument()
  })

  it('marks a roll the DM gave', () => {
    setup({ ...rollHit, value: 3, valueSource: 'user', alternatives: [] })
    expect(screen.getByText('Your roll')).toBeInTheDocument()
    // Only a roll of the service's own dice is rolled again.
    expect(screen.queryByRole('button', { name: 'Roll again' })).not.toBeInTheDocument()
  })

  it('asks which table, and picks one with the service’s command', async () => {
    const { onSay, user } = setup(rollClarify)
    expect(screen.getByText('Several tables fit. Which one should I roll on?')).toBeInTheDocument()
    expect(screen.getByText('Which table?')).toBeInTheDocument()
    const second = screen.getByRole('button', { name: /2\. Night Road Encounters/ })
    expect(within(second).getByText('Lanterns bob in the distance, then go out.')).toBeInTheDocument()
    expect(within(second).getByText('Die: 1d6')).toBeInTheDocument()
    await user.click(second)
    expect(onSay).toHaveBeenLastCalledWith('roll #2', 'Roll on “Night Road Encounters”')

    // What was not counted, and why.
    expect(screen.getByRole('heading', { name: 'Not counted as roll tables' })).toBeInTheDocument()
    expect(screen.getByText('Road Names')).toBeInTheDocument()
    expect(screen.getByText('the dice column is unreadable')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Roll again' })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Show source page' })).not.toBeInTheDocument()
  })

  it('passes on a roll the DM already made when they pick a table', async () => {
    const { onSay, user } = setup({ ...rollClarify, value: 17, valueSource: 'user' })
    await user.click(screen.getByRole('button', { name: /1\. Road Encounters/ }))
    expect(onSay).toHaveBeenLastCalledWith('I rolled a 17 on table #1', 'Roll on “Road Encounters”')
  })

  it('says so for a table without a die', () => {
    setup({
      ...rollClarify,
      options: [{ ...rollClarify.options[0]!, die: null }, rollClarify.options[1]!],
    })
    const first = screen.getByRole('button', { name: /1\. Road Encounters/ })
    expect(within(first).getByText('No die given')).toBeInTheDocument()
    expect(within(first).queryByText(/^Die:/)).not.toBeInTheDocument()
    const second = screen.getByRole('button', { name: /2\. Night Road Encounters/ })
    expect(within(second).getByText('Die: 1d6')).toBeInTheDocument()
  })

  it('doesn’t offer a table that can’t be rolled', () => {
    setup({
      ...rollClarify,
      options: [{ ...rollClarify.options[0]!, rollable: false, note: 'the rows overlap' }],
    })
    const option = screen.getByRole('button', { name: /Road Encounters/ })
    expect(option).toBeDisabled()
    expect(within(option).getByText('Can’t be rolled')).toBeInTheDocument()
    expect(within(option).getByText('the rows overlap')).toBeInTheDocument()
  })

  it.each<[RagRollOutcome, string]>([
    ['missing', 'Row missing'],
    ['refused', 'Not rolled'],
    ['unreliableText', 'Text unclear'],
  ])('shows the page right away when the text can’t be trusted (%s)', (outcome, label) => {
    setup({ ...rollHit, outcome, message: `The ${outcome} message.`, alternatives: [] })
    expect(screen.getByText(label)).toBeInTheDocument()
    expect(screen.getByText(`The ${outcome} message.`)).toBeInTheDocument()
    expect(screen.getByRole('img', { name: 'The page of Road Encounters' })).toHaveAttribute('src', SOURCE)
    expect(screen.getByRole('button', { name: 'Hide source page' })).toBeInTheDocument()
  })

  it('shows the table as read when it was not rolled, or its text is unclear', () => {
    const { unmount } = render(<RollCard roll={{ ...rollHit, outcome: 'refused' }} onSay={vi.fn()} />)
    const details = screen.getByText('The table as read (1 row)').closest('details')!
    expect(details).toHaveAttribute('open')
    expect(within(details).getByText('A cart with a broken wheel blocks the road.')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Roll again' })).not.toBeInTheDocument()
    unmount()

    render(<RollCard roll={{ ...rollHit, outcome: 'unreliableText' }} onSay={vi.fn()} />)
    expect(screen.getByText('Text as read from the page; rows may be cut off')).toBeInTheDocument()
  })

  it.each<[RagRollOutcome, string]>([
    ['ambiguous', 'Unclear'],
    ['notFound', 'No table found'],
    ['notRolled', 'Not rolled'],
    ['unknown', 'Roll'],
  ])('says why there is no result (%s)', (outcome, label) => {
    setup({
      ...rollHit,
      outcome,
      message: 'No table in your library matches “weather”.',
      table: null,
      rows: [],
      source: null,
      alternatives: [],
    })
    expect(screen.getByText(label)).toBeInTheDocument()
    expect(screen.getByText('No table in your library matches “weather”.')).toBeInTheDocument()
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
  })

  it('offers nothing to click while another answer is being written', () => {
    setup(rollHit, true)
    expect(screen.getByRole('button', { name: 'Roll again' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Roll “Night Road Encounters” instead' })).toBeDisabled()
    // Looking at the page is always possible.
    expect(screen.getByRole('button', { name: 'Show source page' })).toBeEnabled()
  })
})
