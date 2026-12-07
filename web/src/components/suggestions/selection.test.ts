import { describe, expect, it } from 'vitest'

import { blockIndexOf } from './selection'

describe('blockIndexOf', () => {
  it('finds the top-level block that holds a node', () => {
    const el = (tag: string, ...children: (Node | string)[]) => {
      const element = document.createElement(tag)
      element.append(...children)
      return element
    }
    const root = el(
      'div',
      el('p', 'One'),
      el('aside', el('p', 'Two ', el('strong', 'bold'))),
      el('p', 'Three'),
    )
    const bold = root.querySelector('strong')?.firstChild ?? null
    expect(blockIndexOf(root, bold)).toBe(1)
    expect(blockIndexOf(root, root.lastElementChild?.firstChild ?? null)).toBe(2)
    expect(blockIndexOf(root, document.createTextNode('elsewhere'))).toBeUndefined()
    expect(blockIndexOf(undefined, bold)).toBeUndefined()
  })
})
