const ID = '[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}'
/** `page:<id>`, `map:<id>`, or an address with `/p/<id>`, `/page/<id>`, `/maps/<id>` and so on. */
const WIKI_TARGET = new RegExp(`^(?:(?:page|map):\\s*|(?:.*/)?(?:p|pages?|maps?)/)${ID}(?:[/?#].*)?$`, 'i')
const WEB_ADDRESS = /^(?:https?:\/\/|mailto:)/i

/**
 * The live answer as plain text, while it streams. The stored answer replaces it with the server's
 * parts, which link a page or map only while the viewer can see it (ADR-160). Until then a wiki
 * reference shows as its label, with no id and no link (INV-5): `[[Label|page:<id>]]`,
 * `[Label](map:<id>)`, or a web address the model made up for a page. Another web link shows as
 * `label (address)`, never as a link. A reference still being written is left out until it is
 * whole.
 */
export function plainText(text: string, streaming = false): string {
  const whole = text
    .replace(/\[\[([^\]|\n]*?)\\?\|[^\]\n]*\]\]/g, (_, label: string) => label.replace(/\\(.)/g, '$1'))
    .replace(
      /\[([^\]\n]*)\]\(\s*<?([^)\s>]*)>?(?:\s+"[^"\n]*")?\s*\)/g,
      (match, label: string, target: string) => {
        const words = label.replace(/\\(.)/g, '$1')
        if (WIKI_TARGET.test(target)) return words
        if (WEB_ADDRESS.test(target)) return words && words !== target ? `${words} (${target})` : target
        return match
      },
    )
  return streaming ? whole.replace(/\[\[[^\]]*$/, '').replace(/\[[^\]\n]*\]\([^)\n]*$/, '') : whole
}
