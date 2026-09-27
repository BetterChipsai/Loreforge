import type { AnyExtension } from '@tiptap/core'
import { Document } from '@tiptap/extension-document'
import { Highlight } from '@tiptap/extension-highlight'
import { TableCell, TableHeader, TableKit } from '@tiptap/extension-table'
import { Placeholder } from '@tiptap/extensions'
import { StarterKit } from '@tiptap/starter-kit'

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

export interface ExtensionOptions {
  placeholder?: string | (() => string)
  mention?: Partial<PageMentionOptions>
  slash?: Partial<SlashOptions>
}

/**
 * The editor's schema. It mirrors the server's allowlist (SPEC §5.2, `domain::richtext`), and
 * `golden.test.ts` proves that what it emits validates there.
 */
export function buildExtensions(options: ExtensionOptions = {}): AnyExtension[] {
  return [
    StarterKit.configure({
      document: false,
      codeBlock: false,
      heading: { levels: [2, 3, 4] },
      link: {
        openOnClick: false,
        autolink: true,
        defaultProtocol: 'https',
        isAllowedUri: (url) => SAFE_LINK.test(url),
        shouldAutoLink: (url) => SAFE_LINK.test(url) || /^[\w.-]+\.[a-z]{2,}/i.test(url),
      },
    }),
    // Secret blocks are allowed only at the top level, so they never nest (SPEC §5.2).
    Document.extend({ content: '(block | secret)+' }),
    TableKit.configure({ table: { resizable: true }, tableCell: false, tableHeader: false }),
    Cell,
    Header,
    Highlight.configure({ multicolor: false }),
    SecretBlock,
    PageMention.configure(options.mention ?? {}),
    SlashCommands.configure(options.slash ?? {}),
    Placeholder.configure({
      placeholder: () => {
        const placeholder = options.placeholder ?? ''
        return typeof placeholder === 'function' ? placeholder() : placeholder
      },
    }),
  ]
}
