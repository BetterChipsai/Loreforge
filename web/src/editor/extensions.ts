import type { AnyExtension } from '@tiptap/core'
import { Document } from '@tiptap/extension-document'
import { Highlight } from '@tiptap/extension-highlight'
import { Link } from '@tiptap/extension-link'
import { OrderedList } from '@tiptap/extension-list'
import { TableCell, TableHeader, TableKit } from '@tiptap/extension-table'
import { Placeholder } from '@tiptap/extensions'
import { StarterKit } from '@tiptap/starter-kit'

import { ImageBlock, type ImageOptions } from './image'
import { SecretBlock } from './secretBlock'
import { PageMention, type PageMentionOptions, SlashCommands, type SlashOptions } from './suggestions'

/** Only these link targets are allowed (INV-7); the server checks again. */
export const SAFE_LINK = /^(https?:\/\/|mailto:)/i

/** Table cells without TipTap's alignment attribute: we offer no alignment, and it would render
 * as a `style` attribute, which the CSP forbids. */
const Cell = TableCell.extend({
  addAttributes() {
    const attributes = { ...this.parent?.() }
    delete attributes.align
    return attributes
  },
})
const Header = TableHeader.extend({
  addAttributes() {
    const attributes = { ...this.parent?.() }
    delete attributes.align
    return attributes
  },
})

/** Pasted links keep only their address: another site's `class`, `target`, `rel` or `title`
 * means nothing here, so they get the same defaults as links made in the editor. */
const SafeLink = Link.extend({
  addAttributes() {
    const attributes = { ...this.parent?.() }
    for (const name of ['target', 'rel', 'class', 'title']) {
      // `null` from parseHTML means "use the default".
      attributes[name] = { ...attributes[name], parseHTML: () => null }
    }
    return attributes
  },
})

/** Ordered lists keep their start number (a whole number, from 0) but no numbering style. */
const NumberedList = OrderedList.extend({
  addAttributes() {
    return {
      ...this.parent?.(),
      start: {
        default: 1,
        parseHTML: (element) => {
          const start = Number(element.getAttribute('start') ?? 1)
          return Number.isInteger(start) && start >= 0 && start <= 2 ** 31 ? start : 1
        },
      },
      type: { default: null, parseHTML: () => null },
    }
  },
})

/**
 * Which subset of the schema a document may use, as on the server (`richtext::Profile`): `full`
 * for page bodies and sheet prompts; `map` for map descriptions (everything but images, ADR-110);
 * `pin` for pin descriptions (paragraphs, bold, italic, links and page mentions, SPEC §8).
 */
export type EditorProfile = 'full' | 'map' | 'pin'

export interface ExtensionOptions {
  placeholder?: string | (() => string)
  mention?: Partial<PageMentionOptions>
  slash?: Partial<SlashOptions>
  image?: Partial<ImageOptions>
  profile?: EditorProfile
}

/**
 * The editor's schema. It mirrors the server's allowlist (SPEC §5.2, `domain::richtext`), and
 * `golden.test.ts` proves that what it emits validates there, pasted HTML included.
 */
export function buildExtensions(options: ExtensionOptions = {}): AnyExtension[] {
  const placeholder = Placeholder.configure({
    placeholder: () => {
      const text = options.placeholder ?? ''
      return typeof text === 'function' ? text() : text
    },
  })
  const link = SafeLink.configure({
    openOnClick: false,
    autolink: true,
    isAllowedUri: (url) => SAFE_LINK.test(url),
  })
  if (options.profile === 'pin') {
    // Paragraphs with bold, italic, links and mentions; nothing else can be typed or pasted.
    return [
      StarterKit.configure({
        document: false,
        codeBlock: false,
        link: false,
        orderedList: false,
        bulletList: false,
        listItem: false,
        listKeymap: false,
        heading: false,
        blockquote: false,
        horizontalRule: false,
        code: false,
        strike: false,
        underline: false,
      }),
      link,
      Document.extend({ content: 'paragraph+' }),
      PageMention.configure(options.mention ?? {}),
      placeholder,
    ]
  }
  const images = options.profile === 'map' ? [] : [ImageBlock.configure(options.image ?? {})]
  return [
    StarterKit.configure({
      document: false,
      codeBlock: false,
      link: false,
      orderedList: false,
      heading: { levels: [2, 3, 4] },
    }),
    // Only explicit http(s) and mailto addresses become links, typed or pasted.
    link,
    NumberedList,
    // Secret blocks are allowed only at the top level, so they never nest (SPEC §5.2).
    Document.extend({ content: '(block | secret)+' }),
    TableKit.configure({ table: { resizable: true }, tableCell: false, tableHeader: false }),
    Cell,
    Header,
    Highlight.configure({ multicolor: false }),
    SecretBlock,
    // Images are blocks, so they may stand at the top level and in secret blocks, lists, quotes
    // and table cells alike (ADR-108). Map descriptions take none.
    ...images,
    PageMention.configure(options.mention ?? {}),
    SlashCommands.configure({
      ...options.slash,
      exclude: options.profile === 'map' ? ['image'] : (options.slash?.exclude ?? []),
    }),
    placeholder,
  ]
}
