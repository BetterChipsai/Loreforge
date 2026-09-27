import { readFileSync, writeFileSync } from 'node:fs'
import { resolve } from 'node:path'

import { Editor, type JSONContent } from '@tiptap/core'
import { afterEach, describe, expect, it } from 'vitest'

import { buildExtensions } from './extensions'

/**
 * The golden corpus: documents built with the real editor configuration and commands, exactly as
 * TipTap serializes them. `crates/domain/tests/golden.rs` validates each one against the server's
 * allowlist, so a TipTap upgrade or an allowlist change that would make saves fail shows up in CI.
 * Regenerate with `UPDATE_GOLDEN=1 npm test -- golden`.
 */
const GOLDEN = resolve(process.cwd(), 'src/editor/golden.json')
const PAGE = '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0b'

let editors: Editor[] = []
afterEach(() => {
  editors.forEach((editor) => editor.destroy())
  editors = []
})

function editor(content?: JSONContent): Editor {
  const instance = new Editor({ extensions: buildExtensions(), content: content ?? '', injectCSS: false })
  editors.push(instance)
  return instance
}

function corpus(): Record<string, JSONContent> {
  const docs: Record<string, JSONContent> = {}

  const formatted = editor()
  formatted.chain().insertContent('Plain, ').toggleBold().insertContent('bold, ').toggleBold().run()
  formatted
    .chain()
    .toggleItalic()
    .insertContent('italic ')
    .toggleItalic()
    .toggleUnderline()
    .insertContent('under ')
    .run()
  formatted
    .chain()
    .toggleUnderline()
    .toggleStrike()
    .insertContent('strike ')
    .toggleStrike()
    .toggleCode()
    .run()
  formatted
    .chain()
    .insertContent('code')
    .toggleCode()
    .toggleHighlight()
    .insertContent(' marked')
    .toggleHighlight()
    .run()
  formatted.chain().setHardBreak().insertContent('after a break').run()
  docs.marks = formatted.getJSON()

  const linked = editor()
  linked.chain().insertContent('A link').selectAll().setLink({ href: 'https://example.com/lore' }).run()
  linked
    .chain()
    .focus('end')
    .insertContent(' and ')
    .insertContent({
      type: 'text',
      text: 'mail',
      marks: [{ type: 'link', attrs: { href: 'mailto:dm@example.com' } }],
    })
  docs.links = linked.getJSON()

  const structure = editor()
  structure.chain().insertContent('Heading').setNode('heading', { level: 2 }).run()
  structure
    .chain()
    .focus('end')
    .insertContent([{ type: 'paragraph' }])
    .insertContent('Sub')
    .setNode('heading', { level: 3 })
    .run()
  structure
    .chain()
    .focus('end')
    .insertContent([{ type: 'paragraph' }])
    .insertContent('One')
    .toggleBulletList()
    .run()
  structure.chain().focus('end').splitListItem('listItem').insertContent('Two').run()
  structure.chain().focus('end').liftListItem('listItem').insertContent('Numbered').toggleOrderedList().run()
  structure.chain().focus('end').liftListItem('listItem').insertContent('Quoted').toggleBlockquote().run()
  structure.chain().focus('end').setHorizontalRule().run()
  docs.structure = structure.getJSON()

  const table = editor()
  table.chain().insertTable({ rows: 2, cols: 2, withHeaderRow: true }).insertContent('Cell').run()
  docs.table = table.getJSON()

  const secret = editor({
    type: 'doc',
    content: [
      { type: 'paragraph', content: [{ type: 'text', text: 'Open text.' }] },
      { type: 'paragraph', content: [{ type: 'text', text: 'The innkeeper is a spy.' }] },
    ],
  })
  secret.chain().setTextSelection(15).makeSecret().run()
  docs.secret = secret.getJSON()

  const mention = editor()
  mention
    .chain()
    .insertContent('Ask ')
    .insertContent([{ type: 'pageMention', attrs: { pageId: PAGE, label: 'the innkeeper' } }])
    .insertContent(' about it.')
    .run()
  docs.mention = mention.getJSON()

  return docs
}

/** Secret block ids are random; the corpus pins them so the file is stable. */
function stable(docs: Record<string, JSONContent>): Record<string, JSONContent> {
  return JSON.parse(
    JSON.stringify(docs).replace(/"id":"[0-9a-f-]{36}"/g, '"id":"0192a0b1-0000-7000-8000-000000000001"'),
  ) as Record<string, JSONContent>
}

describe('golden corpus', () => {
  it('matches what the editor emits today', () => {
    const docs = stable(corpus())
    if (process.env.UPDATE_GOLDEN) writeFileSync(GOLDEN, `${JSON.stringify(docs, null, 2)}\n`)
    const golden = JSON.parse(readFileSync(GOLDEN, 'utf8')) as Record<string, JSONContent>
    expect(docs).toEqual(golden)
  })

  it('keeps secret blocks at the top level and gives each an id', () => {
    const docs = corpus()
    const secret = docs.secret?.content?.find((node) => node.type === 'secretBlock')
    expect(secret?.attrs?.audience).toEqual({ kind: 'dm' })
    expect(secret?.attrs?.id).toMatch(/^[0-9a-f-]{36}$/)
  })
})
