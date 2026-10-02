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
const ASSET = '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0c'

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

  // Formatting that covers a mention marks the mention too.
  const boldMention = editor()
  boldMention
    .chain()
    .insertContent('Ask ')
    .insertContent([{ type: 'pageMention', attrs: { pageId: PAGE, label: 'the innkeeper' } }])
    .selectAll()
    .toggleBold()
    .toggleItalic()
    .run()
  docs.formattedMention = boldMention.getJSON()

  // HTML as other sites and word processors put it on the clipboard.
  const pasted = editor()
  pasted.commands.insertContent(
    '<p><a class="external text" target="_self" rel="nofollow" title="Lore" href="https://example.com/a">' +
      'a link</a> and <a href="javascript:alert(1)">a script</a></p>' +
      '<ol type="a" start="3"><li><p>lettered</p></li></ol>' +
      '<ol start="-2"><li style="list-style-type: lower-roman"><p>roman</p></li></ol>' +
      '<table><tr><th style="text-align: right">head</th></tr><tr><td align="center">cell</td></tr></table>',
  )
  docs.pasted = pasted.getJSON()

  // An image with every attribute, then one as an upload inserts it (in the empty last paragraph).
  const image = editor()
  image
    .chain()
    .insertContent('The tower:')
    .insertImage({ assetId: ASSET, alt: 'The old tower at dusk', caption: 'Seen from the bay', size: 'full' })
    .run()
  image.chain().focus('end').insertImage({ assetId: ASSET }).run()
  docs.image = image.getJSON()

  const secretImage = editor({
    type: 'doc',
    content: [
      {
        type: 'secretBlock',
        attrs: { id: null, audience: { kind: 'dm' }, label: null },
        content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Her real face:' }] }],
      },
    ],
  })
  // The end of the paragraph inside the block.
  secretImage.chain().setTextSelection(16).insertImage({ assetId: ASSET, alt: 'A scarred face' }).run()
  docs.secretImage = secretImage.getJSON()

  // After the item's paragraph: a list item always starts with one.
  const listImage = editor()
  listImage
    .chain()
    .insertContent('The docks')
    .toggleBulletList()
    .insertImage({ assetId: ASSET, size: 'small' })
    .run()
  docs.listImage = listImage.getJSON()

  // Other sites' images (and figures that only look like ours) have no uploaded image behind them.
  const pastedImages = editor()
  pastedImages.commands.insertContent(
    '<p>Look: <img src="https://example.com/tower.png" alt="A tower"></p>' +
      '<img src="https://example.com/map.png">' +
      '<figure><img src="https://example.com/x.png"><figcaption>Not ours</figcaption></figure>' +
      '<figure data-lf-image data-asset-id="https://example.com/y.png"><img src="https://example.com/y.png"></figure>',
  )
  docs.pastedImages = pastedImages.getJSON()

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

  it('drops what other sites put on pasted links and lists', () => {
    const pasted = corpus().pasted
    const text = JSON.stringify(pasted)
    for (const foreign of [
      'external',
      '_self',
      'Lore',
      'javascript',
      'lower-roman',
      '"a"',
      'right',
      'center',
    ]) {
      expect(text).not.toContain(foreign)
    }
    const lists = (pasted?.content ?? []).filter((node) => node.type === 'orderedList')
    expect(lists.map((list) => list.attrs)).toEqual([
      { start: 3, type: null },
      { start: 1, type: null },
    ])
  })

  it('drops images pasted from other sites', () => {
    const text = JSON.stringify(corpus().pastedImages)
    expect(text).not.toContain('"image"')
    expect(text).not.toContain('example.com')
  })

  it('puts images in secret blocks and after a list item’s paragraph', () => {
    const docs = corpus()
    const secret = docs.secretImage?.content?.find((node) => node.type === 'secretBlock')
    expect(secret?.content?.map((node) => node.type)).toContain('image')
    const item = docs.listImage?.content?.[0]?.content?.[0]
    expect(item?.type).toBe('listItem')
    expect(item?.content?.map((node) => node.type).slice(0, 2)).toEqual(['paragraph', 'image'])
  })

  it('keeps secret blocks at the top level and gives each an id', () => {
    const docs = corpus()
    const secret = docs.secret?.content?.find((node) => node.type === 'secretBlock')
    expect(secret?.attrs?.audience).toEqual({ kind: 'dm' })
    expect(secret?.attrs?.id).toMatch(/^[0-9a-f-]{36}$/)
  })
})
