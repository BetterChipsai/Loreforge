/**
 * The model is told not to write wiki mentions (`[[Label|page:<id>]]`), but a tool's text is full
 * of them and some may slip into an answer. The answer is plain text: a mention shows as its label,
 * with no id and no link (INV-5).
 */
export function plainText(text: string): string {
  return text.replace(/\[\[([^\]|]*)\|[^\]]*\]\]/g, '$1')
}
