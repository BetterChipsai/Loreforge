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
