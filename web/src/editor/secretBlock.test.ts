import { Editor } from '@tiptap/core'
import { afterEach, describe, expect, it } from 'vitest'

import { buildExtensions } from './extensions'

let editor: Editor | null = null
afterEach(() => editor?.destroy())

function secretIds(instance: Editor): string[] {
  return (instance.getJSON().content ?? [])
    .filter((node) => node.type === 'secretBlock')
    .map((node) => String(node.attrs?.id))
}

describe('secret blocks', () => {
  it('get fresh ids when a copy duplicates one (e.g. after paste)', () => {
    const block = {
      type: 'secretBlock',
      attrs: { id: '11111111-1111-4111-8111-111111111111', audience: { kind: 'dm' }, label: null },
      content: [{ type: 'paragraph', content: [{ type: 'text', text: 'x' }] }],
    }
    editor = new Editor({ extensions: buildExtensions(), content: { type: 'doc', content: [block] } })
    editor.commands.insertContentAt(editor.state.doc.content.size, block)
    const ids = secretIds(editor)
    expect(ids).toHaveLength(2)
    expect(ids[0]).toBe('11111111-1111-4111-8111-111111111111')
    expect(ids[1]).not.toBe(ids[0])
  })

  it('cannot be nested or placed inside lists (they only live at the top level)', () => {
    editor = new Editor({
      extensions: buildExtensions(),
      content: {
        type: 'doc',
        content: [
          {
            type: 'bulletList',
            content: [
              {
                type: 'listItem',
                content: [{ type: 'paragraph', content: [{ type: 'text', text: 'item' }] }],
              },
            ],
          },
        ],
      },
    })
    editor.commands.setTextSelection(4)
    expect(editor.commands.makeSecret()).toBe(false)
  })

  it('unwrap back into ordinary content', () => {
    editor = new Editor({
      extensions: buildExtensions(),
      content: {
        type: 'doc',
        content: [
          {
            type: 'secretBlock',
            attrs: { id: null, audience: { kind: 'dm' }, label: null },
            content: [
              { type: 'paragraph', content: [{ type: 'text', text: 'one' }] },
              { type: 'paragraph', content: [{ type: 'text', text: 'two' }] },
            ],
          },
        ],
      },
    })
    editor.commands.setTextSelection(3)
    expect(editor.commands.unwrapSecret()).toBe(true)
    const content = editor.getJSON().content ?? []
    // The seal is gone; the text stays (TipTap keeps a trailing empty paragraph).
    expect(content.map((node) => node.type)).not.toContain('secretBlock')
    expect(editor.getText()).toContain('one')
    expect(editor.getText()).toContain('two')
  })
})

describe('secret block edges', () => {
  // The document's blocks, without the empty paragraph TipTap keeps at the end.
  const blocks = (instance: Editor) => {
    const content = [...(instance.getJSON().content ?? [])]
    while (content.at(-1)?.type === 'paragraph' && !content.at(-1)?.content) content.pop()
    return content
  }
  const paragraph = (text: string) => ({ type: 'paragraph', content: [{ type: 'text', text }] })
  const secret = (id: string, audience: object, text: string) => ({
    type: 'secretBlock',
    attrs: { id, audience, label: null },
    content: [paragraph(text)],
  })
  const dmBlock = secret('11111111-1111-4111-8111-111111111111', { kind: 'dm' }, 'hidden')
  const playersBlock = secret(
    '22222222-2222-4222-8222-222222222222',
    { kind: 'players', players: ['33333333-3333-4333-8333-333333333333'] },
    'shared',
  )

  // One keystroke at the seal must never move text across it or join two blocks, since either
  // would change who sees that text without an explicit reveal (INV-6).
  const cases: { name: string; content: object[]; cursor: number; key: string }[] = [
    {
      name: 'Backspace at the start of a block',
      content: [paragraph('public'), dmBlock],
      cursor: 10,
      key: 'Backspace',
    },
    { name: 'Delete just before a block', content: [paragraph('public'), dmBlock], cursor: 7, key: 'Delete' },
    { name: 'Backspace between two blocks', content: [playersBlock, dmBlock], cursor: 12, key: 'Backspace' },
    {
      name: 'Backspace just after a block',
      content: [dmBlock, paragraph('public')],
      cursor: 12,
      key: 'Backspace',
    },
    {
      name: 'Delete at the end of a block',
      content: [dmBlock, paragraph('public')],
      cursor: 9,
      key: 'Delete',
    },
  ]
  for (const { name, content, cursor, key } of cases) {
    it(`keep their content on ${name}`, () => {
      editor = new Editor({ extensions: buildExtensions(), content: { type: 'doc', content } })
      const before = blocks(editor)
      editor.commands.setTextSelection(cursor)
      editor.commands.keyboardShortcut(key)
      expect(blocks(editor)).toEqual(before)
    })
  }
})
