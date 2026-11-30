import '@/i18n'

import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import type { MapPoint } from '@/api/maps'

import { type Draft, emptyDraft, type ShapeTool } from './drawing'
import { DrawingBar, type DrawingBarProps } from './DrawingBar'

function draft(tool: ShapeTool, count: number): Draft {
  const points: MapPoint[] = Array.from({ length: count }, (_, index) => ({ x: index * 10, y: index % 2 }))
  return { tool, points }
}

const HINT = 'Click the map to add a pin.'
const IDS = { instructions: 'instructions', keys: 'keys' }

function propsOf(extra: Partial<DrawingBarProps> = {}): DrawingBarProps {
  return {
    draft: emptyDraft('polygon'),
    hint: HINT,
    busy: false,
    refusal: null,
    refusals: 0,
    ids: IDS,
    onPlaceCentre: vi.fn(),
    onDraw: vi.fn(),
    ...extra,
  }
}

function renderBar(extra: Partial<DrawingBarProps> = {}) {
  const props = propsOf(extra)
  const view = render(<DrawingBar {...props} />)
  /** The bar again, with the same callbacks. */
  const bar = (next: Partial<DrawingBarProps>) => view.rerender(<DrawingBar {...props} {...next} />)
  return { ...props, ...view, bar }
}

/** The text the bar says as it changes (its live region). */
function live(container: HTMLElement): string {
  return container.querySelector('[aria-live="polite"]')?.textContent ?? ''
}

function button(name: string): HTMLElement {
  return screen.getByRole('button', { name })
}

/** Whether a button can act now: one that can't says so, and keeps focus (never `disabled`). */
function blocked(name: string): boolean {
  const element = button(name)
  expect(element).toBeEnabled()
  return element.getAttribute('aria-disabled') === 'true'
}

describe('DrawingBar', () => {
  it('says what to do next, politely, and how to draw with the keyboard', () => {
    const { container, bar } = renderBar()
    expect(live(container)).toBe('Click the map to set the first corner.')
    expect(screen.getByText(/With the keyboard, move the map with the arrow keys/)).toHaveAttribute(
      'id',
      'keys',
    )
    bar({ draft: draft('polygon', 1) })
    expect(live(container)).toBe('1 corner set. Click to add the next one.')
    bar({ draft: draft('polygon', 2) })
    expect(live(container)).toBe('2 corners set. Click to add the next one.')
    bar({ draft: draft('polygon', 4) })
    expect(live(container)).toBe(
      '4 corners set. Click to add more. To finish, click the first corner, double-click or press Enter.',
    )
    bar({ draft: emptyDraft('rectangle') })
    expect(live(container)).toBe('Click the map to set one corner.')
    bar({ draft: draft('rectangle', 1) })
    expect(live(container)).toBe('Click the opposite corner.')
    bar({ draft: emptyDraft('circle') })
    expect(live(container)).toBe('Click the map to set the centre.')
    bar({ draft: draft('circle', 1) })
    expect(live(container)).toBe('Click where the edge goes.')
  })

  it('keeps one live region from the pin tool on, so the first instruction is said too', () => {
    const { container, bar } = renderBar({ draft: null })
    const region = container.querySelector('[aria-live="polite"]')
    expect(region).toHaveTextContent(HINT)
    expect(region).toHaveAttribute('id', 'instructions')
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
    bar({ draft: emptyDraft('polygon') })
    // The same element, now with the instruction: a region that is already there is read out.
    expect(container.querySelector('[aria-live="polite"]')).toBe(region)
    expect(region).toHaveTextContent('Click the map to set the first corner.')
    bar({ draft: null })
    expect(container.querySelector('[aria-live="polite"]')).toBe(region)
    expect(region).toHaveTextContent(HINT)
  })

  it('says why a step was refused', () => {
    const { container, bar } = renderBar({ draft: draft('polygon', 3), refusal: 'degenerate', refusals: 1 })
    expect(live(container)).toMatch(/^3 corners set\. .* All the corners lie on one line/)
    bar({ draft: draft('polygon', 500), refusal: 'tooMany', refusals: 2 })
    expect(live(container)).toMatch(/A polygon has at most 500 corners\. Finish it, or remove a corner\.$/)
    bar({ draft: draft('polygon', 2), refusal: 'same', refusals: 3 })
    expect(live(container)).toBe(
      '2 corners set. Click to add the next one. A corner is already there. Place the next one somewhere else, or move the map first.',
    )
    bar({ draft: draft('rectangle', 1), refusal: 'flat', refusals: 4 })
    expect(live(container)).toBe(
      'Click the opposite corner. The opposite corner can’t be level with the first one, or straight above or below it. Place it diagonally across.',
    )
    bar({ draft: draft('circle', 1), refusal: 'flat', refusals: 5 })
    expect(live(container)).toMatch(
      /^Click where the edge goes\. The edge has to be some way from the centre/,
    )
  })

  it('says a refusal again when it comes again', () => {
    const { container, bar } = renderBar({ draft: draft('polygon', 2), refusal: 'same', refusals: 1 })
    const said = container.querySelector('[aria-live="polite"] span')
    bar({ draft: draft('polygon', 2), refusal: 'same', refusals: 2 })
    // A new node with the same words: the live region reads it out again.
    const again = container.querySelector('[aria-live="polite"] span')
    expect(again).toHaveTextContent(/A corner is already there/)
    expect(again).not.toBe(said)
  })

  it('places a point in the centre, removes the last one, finishes and cancels', async () => {
    const user = userEvent.setup()
    const { onPlaceCentre, onDraw } = renderBar({ draft: draft('polygon', 3) })
    await user.click(button('Place a point in the centre'))
    expect(onPlaceCentre).toHaveBeenCalledTimes(1)
    await user.click(button('Remove last point'))
    expect(onDraw).toHaveBeenLastCalledWith({ type: 'undo' })
    await user.click(button('Finish shape'))
    expect(onDraw).toHaveBeenLastCalledWith({ type: 'finish' })
    await user.click(button('Cancel shape'))
    expect(onDraw).toHaveBeenLastCalledWith({ type: 'cancel' })
  })

  it('works from the keyboard alone', async () => {
    const user = userEvent.setup()
    const { onPlaceCentre, onDraw } = renderBar({ draft: draft('polygon', 3) })
    await user.tab()
    expect(button('Place a point in the centre')).toHaveFocus()
    await user.keyboard('{Enter}')
    expect(onPlaceCentre).toHaveBeenCalledTimes(1)
    await user.tab()
    await user.tab()
    expect(button('Finish shape')).toHaveFocus()
    await user.keyboard(' ')
    expect(onDraw).toHaveBeenLastCalledWith({ type: 'finish' })
  })

  it('offers only what the draft allows, keeping every button focusable', async () => {
    const user = userEvent.setup()
    const { bar, onDraw, onPlaceCentre } = renderBar()
    expect(blocked('Place a point in the centre')).toBe(false)
    expect(blocked('Remove last point')).toBe(true)
    expect(blocked('Finish shape')).toBe(true)
    expect(blocked('Cancel shape')).toBe(true)
    // A blocked button does nothing, and keeps focus.
    await user.click(button('Cancel shape'))
    expect(button('Cancel shape')).toHaveFocus()
    expect(onDraw).not.toHaveBeenCalled()

    bar({ draft: draft('polygon', 2) })
    expect(blocked('Remove last point')).toBe(false)
    expect(blocked('Finish shape')).toBe(true)
    expect(blocked('Cancel shape')).toBe(false)

    // A rectangle or circle finishes by its second click; "Finish" is only there to try again.
    bar({ draft: draft('rectangle', 1) })
    expect(screen.queryByRole('button', { name: 'Finish shape' })).not.toBeInTheDocument()
    bar({ draft: draft('circle', 2) })
    expect(blocked('Finish shape')).toBe(false)

    // While the shape is being created, nothing is left to do: it can't be cancelled any more.
    bar({ draft: draft('polygon', 3), busy: true })
    expect(blocked('Place a point in the centre')).toBe(true)
    expect(blocked('Remove last point')).toBe(true)
    expect(blocked('Finish shape')).toBe(true)
    expect(blocked('Cancel shape')).toBe(true)
    await user.click(button('Finish shape'))
    await user.click(button('Cancel shape'))
    await user.click(button('Place a point in the centre'))
    expect(onDraw).not.toHaveBeenCalled()
    expect(onPlaceCentre).not.toHaveBeenCalled()
  })
})
