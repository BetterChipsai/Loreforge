/** The server wraps each matched word of a snippet in these private-use characters. */
export const MARK_START = ''
export const MARK_END = ''

export interface SnippetPart {
  text: string
  marked: boolean
}

/**
 * Splits a search snippet into plain and highlighted runs, so React can render the highlights as
 * `<mark>` elements around text (never as HTML). An end without a start is dropped, and a start
 * without an end highlights to the end of the line.
 */
export function parseSnippet(snippet: string): SnippetPart[] {
  const parts: SnippetPart[] = []
  let marked = false
  let text = ''
  const flush = () => {
    if (!text) return
    const last = parts.at(-1)
    if (last && last.marked === marked) last.text += text
    else parts.push({ text, marked })
    text = ''
  }
  for (const char of snippet) {
    if (char === MARK_START || char === MARK_END) {
      flush()
      marked = char === MARK_START
    } else {
      text += char
    }
  }
  flush()
  return parts
}
