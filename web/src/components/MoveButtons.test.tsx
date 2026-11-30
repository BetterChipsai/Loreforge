import '@/i18n'

import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import i18n from 'i18next'
import { useState } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { MoveButtons } from './MoveButtons'

/** `items` with `item` swapped with its neighbour `step` away. */
function swapped(items: readonly string[], item: string, step: -1 | 1) {
  const from = items.indexOf(item)
  const other = items[from + step]
  if (other === undefined) return [...items]
  const next = [...items]
  next[from] = other
  next[from + step] = item
  return next
}

/**
 * A list as the panels keep one: rows keyed by id, so React moves a row's node when the order
 * changes. With `later`, each move waits until "Reply" lands the oldest one, as a move does after
 * the server's answer.
 */
function List({
  initial,
  later = false,
  onMove,
}: {
  initial: string[]
  later?: boolean
  onMove?: () => void
}) {
  const [items, setItems] = useState(initial)
  const [waiting, setWaiting] = useState<{ item: string; step: -1 | 1 }[]>([])
  return (
    <>
      <ul>
        {items.map((item, index) => (
          <li key={item}>
            {item}
            <MoveButtons
              name={item}
              index={index}
              count={items.length}
              onMove={(step) => {
                onMove?.()
                if (later) setWaiting((current) => [...current, { item, step }])
                else setItems((current) => swapped(current, item, step))
              }}
            />
          </li>
        ))}
      </ul>
      {/* Clicked with element.click(), which leaves focus where it is. */}
      <button
        type="button"
        tabIndex={-1}
        onClick={() => {
          const [first, ...rest] = waiting
          if (!first) return
          setItems((current) => swapped(current, first.item, first.step))
          setWaiting(rest)
        }}
      >
        Reply
      </button>
      <input aria-label="Elsewhere" />
    </>
  )
}

// eslint-disable-next-line @typescript-eslint/unbound-method -- called below with the parent as `this`
const { insertBefore, appendChild } = Node.prototype

/**
 * Browsers drop focus from inside a node that is moved (it is removed and inserted again), and
 * React gives it back; jsdom keeps it. This drops it as browsers do, so the tests see what a DM
 * would.
 */
function dropFocusOnMove() {
  const blurInside = (node: Node) => {
    const focused = document.activeElement
    if (node.isConnected && focused instanceof HTMLElement && node.contains(focused)) focused.blur()
  }
  Node.prototype.insertBefore = function <T extends Node>(this: Node, node: T, child: Node | null) {
    blurInside(node)
    return insertBefore.call(this, node, child) as T
  }
  Node.prototype.appendChild = function <T extends Node>(this: Node, node: T) {
    blurInside(node)
    return appendChild.call(this, node) as T
  }
}

const order = () => screen.getAllByRole('listitem').map((row) => row.firstChild?.textContent)
const button = (name: string) => screen.getByRole('button', { name })
const reply = () => act(() => button('Reply').click())

describe('MoveButtons', () => {
  beforeEach(dropFocusOnMove)
  afterEach(async () => {
    Node.prototype.insertBefore = insertBefore
    Node.prototype.appendChild = appendChild
    await i18n.changeLanguage('en')
  })

  it('names the item, and says so at either end', async () => {
    render(<List initial={['Towns', 'Rumours']} />)
    expect(button('Move Towns up')).toHaveAttribute('aria-disabled', 'true')
    expect(button('Move Towns down')).not.toHaveAttribute('aria-disabled')
    await act(() => i18n.changeLanguage('de'))
    expect(button('Rumours nach oben schieben')).not.toHaveAttribute('aria-disabled')
    expect(button('Rumours nach unten schieben')).toHaveAttribute('aria-disabled', 'true')
  })

  it('keeps focus on the pressed button when the item moves down', async () => {
    const user = userEvent.setup()
    render(<List initial={['A', 'B', 'C']} />)
    await user.click(button('Move A down'))
    expect(order()).toEqual(['B', 'A', 'C'])
    expect(button('Move A down')).toHaveFocus()
  })

  it('keeps focus on the pressed button when the item moves up', async () => {
    const user = userEvent.setup()
    render(<List initial={['A', 'B', 'C', 'D']} />)
    await user.click(button('Move C up'))
    expect(order()).toEqual(['A', 'C', 'B', 'D'])
    expect(button('Move C up')).toHaveFocus()
  })

  it('moves focus to Up when the item reaches the bottom', async () => {
    const user = userEvent.setup()
    render(<List initial={['A', 'B', 'C']} />)
    await user.click(button('Move B down'))
    expect(order()).toEqual(['A', 'C', 'B'])
    expect(button('Move B down')).toHaveAttribute('aria-disabled', 'true')
    expect(button('Move B up')).toHaveFocus()
  })

  it('moves focus to Down when the item reaches the top', async () => {
    const user = userEvent.setup()
    render(<List initial={['A', 'B', 'C']} />)
    await user.click(button('Move B up'))
    expect(order()).toEqual(['B', 'A', 'C'])
    expect(button('Move B up')).toHaveAttribute('aria-disabled', 'true')
    expect(button('Move B down')).toHaveFocus()
  })

  it('follows an item from the top to the bottom from the keyboard', async () => {
    const user = userEvent.setup()
    render(<List initial={['A', 'B', 'C']} />)
    act(() => button('Move A down').focus())
    await user.keyboard('{Enter}')
    expect(order()).toEqual(['B', 'A', 'C'])
    expect(button('Move A down')).toHaveFocus()
    await user.keyboard(' ')
    expect(order()).toEqual(['B', 'C', 'A'])
    expect(button('Move A up')).toHaveFocus()
    // Up from there walks it back.
    await user.keyboard('{Enter}{Enter}')
    expect(order()).toEqual(['A', 'B', 'C'])
    expect(button('Move A down')).toHaveFocus()
  })

  it('does nothing at either end, keeping focus', async () => {
    const user = userEvent.setup()
    const onMove = vi.fn()
    render(<List initial={['A', 'B']} onMove={onMove} />)
    await user.click(button('Move A up'))
    expect(button('Move A up')).toHaveFocus()
    await user.click(button('Move B down'))
    expect(button('Move B down')).toHaveFocus()
    expect(onMove).not.toHaveBeenCalled()
    expect(order()).toEqual(['A', 'B'])
  })

  it('gives focus back when the move lands after the reply', async () => {
    const user = userEvent.setup()
    render(<List initial={['A', 'B', 'C']} later />)
    await user.click(button('Move A down'))
    expect(order()).toEqual(['A', 'B', 'C'])
    reply()
    expect(order()).toEqual(['B', 'A', 'C'])
    expect(button('Move A down')).toHaveFocus()
  })

  it('gives focus back to the pressed button when the browser lost it before the move landed', async () => {
    const user = userEvent.setup()
    render(<List initial={['A', 'B', 'C']} later />)
    await user.click(button('Move A down'))
    // Lost before the commit that moves the row (a re-render while the write is pending), so
    // React has nothing to restore: only MoveButtons brings it back.
    act(() => button('Move A down').blur())
    expect(document.body).toHaveFocus()
    reply()
    expect(order()).toEqual(['B', 'A', 'C'])
    expect(button('Move A down')).toHaveFocus()
  })

  it('gives focus back after each of two quick moves', async () => {
    const user = userEvent.setup()
    render(<List initial={['A', 'B', 'C']} later />)
    await user.click(button('Move A down'))
    await user.keyboard('{Enter}')
    reply()
    expect(order()).toEqual(['B', 'A', 'C'])
    expect(button('Move A down')).toHaveFocus()
    reply()
    expect(order()).toEqual(['B', 'C', 'A'])
    expect(button('Move A up')).toHaveFocus()
  })

  it('leaves focus where the user took it before the move landed', async () => {
    const user = userEvent.setup()
    render(<List initial={['A', 'B', 'C']} later />)
    await user.click(button('Move A down'))
    await user.click(screen.getByRole('textbox', { name: 'Elsewhere' }))
    reply()
    expect(order()).toEqual(['B', 'A', 'C'])
    expect(screen.getByRole('textbox', { name: 'Elsewhere' })).toHaveFocus()
  })

  it('gives focus back only to the item moved last', async () => {
    const user = userEvent.setup()
    render(<List initial={['A', 'B', 'C']} later />)
    await user.click(button('Move A down'))
    reply()
    // B moves down past A. React moves B's row, and A's row comes first: focus still goes to B.
    await user.click(button('Move B down'))
    reply()
    expect(order()).toEqual(['A', 'B', 'C'])
    expect(button('Move B down')).toHaveFocus()
  })
})
