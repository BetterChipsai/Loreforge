import { Editor, type JSONContent } from '@tiptap/core'
import { afterEach, describe, expect, it } from 'vitest'

import { buildExtensions } from './extensions'
import { slashItems } from './suggestions'

let editor: Editor | null = null
afterEach(() => editor?.destroy())

function types(node: JSONContent, out = new Set<string>()): Set<string> {
  if (node.type) out.add(node.type)
  for (const mark of node.marks ?? []) out.add(`mark:${mark.type}`)
  for (const child of node.content ?? []) types(child, out)
  return out
}

describe('editor profiles (the server allowlists per profile)', () => {
  it('keeps pin descriptions to paragraphs, bold, italic, links and mentions', () => {
    editor = new Editor({
      extensions: buildExtensions({ profile: 'pin' }),
      content:
        '<h2>Title</h2><ul><li>item</li></ul><blockquote>quote</blockquote>' +
        '<p><strong>b</strong> <em>i</em> <u>u</u> <s>s</s> <code>c</code> <mark>m</mark> ' +
        '<a href="https://example.org">link</a></p>',
    })
    const found = types(editor.getJSON())
    expect([...found].sort()).toEqual(['doc', 'mark:bold', 'mark:italic', 'mark:link', 'paragraph', 'text'])
    expect(editor.getText()).toContain('Title')
    expect(editor.getText()).toContain('quote')
  })

  it('leaves images out of map descriptions, and only there', () => {
    const names = (profile?: 'map' | 'full') =>
      buildExtensions(profile ? { profile } : {}).map((extension) => extension.name)
    expect(names('map')).not.toContain('image')
    expect(names('map')).toContain('secretBlock')
    expect(names()).toContain('image')
    expect(slashItems('', (key) => key, ['image']).map((item) => item.key)).not.toContain('image')
    expect(slashItems('', (key) => key).map((item) => item.key)).toContain('image')
  })
})
