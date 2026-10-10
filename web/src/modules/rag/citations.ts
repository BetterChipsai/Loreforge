import type { RagSource } from './api/client'

/** A citation marker in an answer, such as `[Example Bestiary.pdf p.12–13, 15]`. */
export interface Citation {
  /** The marker as written. */
  raw: string
  /** The book's file name as cited, with any folders (`Tables/Road Encounters.pdf`). */
  pdf: string
  /** The pages as written after `p.` (`12–13, 15`, `?`). */
  pagesText: string
  /** The cited pages in order, without repeats; empty for `p.?`. */
  pages: number[]
}

export type Segment = { type: 'text'; text: string } | { type: 'citation'; citation: Citation }

/** `[<file>.pdf p.<pages>]`, never across brackets or lines. */
const MARKER = /\[([^[\]\n]{1,300}?\.pdf)[ \t\u00a0]+p\.[ \t\u00a0]*([^[\]\n]{1,80})\]/giu
const SINGLE = /^(\d{1,6})$/u
const RANGE = /^(\d{1,6})\s*[-–—]\s*(\d{1,6})$/u
/** At most this many pages of one citation are offered (a range can be long). */
const MAX_PAGES = 30

/** The pages of `p.…`: numbers, ranges and `?`, separated by commas. `null` if it isn't that. */
export function parsePages(text: string): number[] | null {
  const pages: number[] = []
  const add = (page: number) => {
    if (page >= 1 && pages.length < MAX_PAGES && !pages.includes(page)) pages.push(page)
  }
  for (const part of text.split(',')) {
    const item = part.trim()
    if (item === '?') continue
    const single = SINGLE.exec(item)
    if (single) {
      add(Number(single[1]))
      continue
    }
    const range = RANGE.exec(item)
    if (!range) return null
    const [from, to] = [Number(range[1]), Number(range[2])]
    const [lo, hi] = from <= to ? [from, to] : [to, from]
    for (let page = lo; page <= hi && pages.length < MAX_PAGES; page += 1) add(page)
  }
  return pages
}

/**
 * Splits an answer into plain text and citation markers. Everything stays text: a marker becomes
 * data for a chip, never markup, whatever it contains.
 */
export function parseCitations(text: string): Segment[] {
  const segments: Segment[] = []
  let last = 0
  for (const match of text.matchAll(MARKER)) {
    const [raw, pdf = '', pagesText = ''] = match
    const pages = parsePages(pagesText)
    if (pages === null) continue
    if (match.index > last) segments.push({ type: 'text', text: text.slice(last, match.index) })
    segments.push({ type: 'citation', citation: { raw, pdf, pagesText: pagesText.trim(), pages } })
    last = match.index + raw.length
  }
  if (last < text.length) segments.push({ type: 'text', text: text.slice(last) })
  return segments
}

/** The book a citation points at, from the answer's sources (by file name, then page). */
export function bookIdFor(citation: Citation, sources: readonly RagSource[]): string | undefined {
  const sameBook = (source: RagSource) => source.sourcePdf === citation.pdf
  const sameBookAnyCase = (source: RagSource) => source.sourcePdf.toLowerCase() === citation.pdf.toLowerCase()
  const page = citation.pages[0]
  return (
    sources.find((source) => sameBook(source) && source.page === page) ??
    sources.find(sameBook) ??
    sources.find(sameBookAnyCase)
  )?.bookId
}
