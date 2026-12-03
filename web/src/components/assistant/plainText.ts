/**
 * The model is told not to write wiki mentions (`[[Label|page:<id>]]`), but a tool's text is full
 * of them and some may slip into an answer. The answer is plain text: a mention shows as its label,
 * with no id and no link (INV-5). While an answer streams, a mention still being written (no
 * closing brackets yet) is left out until it is whole.
 */
export function plainText(text: string, streaming = false): string {
  const whole = text.replace(/\[\[([^\]|]*)\|[^\]]*\]\]/g, '$1')
  return streaming ? whole.replace(/\[\[[^\]]*$/, '') : whole
}
