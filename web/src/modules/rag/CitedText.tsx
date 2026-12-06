import { memo, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { cn } from '@/lib/cn'

import { bookPageUrl, type RagSource } from './api/client'
import { bookIdFor, type Citation, parseCitations } from './citations'
import { bookTitle } from './format'
import { PageDialog } from './PageDialog'

/**
 * An answer as plain text (never markup), with its citation markers turned into chips that open
 * the cited page. A citation the answer's sources don't cover stays a plain label. Rendered again
 * only for another text, list of sources or class: each chip holds a page dialog.
 */
export const CitedText = memo(function CitedText({
  text,
  sources,
  className,
}: {
  text: string
  sources: readonly RagSource[]
  className?: string
}) {
  const segments = useMemo(() => parseCitations(text), [text])
  return (
    <p className={cn('break-words whitespace-pre-wrap', className)}>
      {segments.map((segment, index) =>
        segment.type === 'text' ? (
          segment.text
        ) : (
          <CitationChip
            key={index}
            citation={segment.citation}
            bookId={bookIdFor(segment.citation, sources)}
          />
        ),
      )}
    </p>
  )
})

const chip = 'mx-0.5 inline-flex items-baseline rounded-sm border px-1.5 text-sm whitespace-normal'

function CitationChip({ citation, bookId }: { citation: Citation; bookId: string | undefined }) {
  const { t } = useTranslation('rag')
  const [open, setOpen] = useState(false)
  const pages = t('citation.pages', { pages: citation.pagesText })
  const label = `${bookTitle(citation.pdf)} ${pages}`

  if (!bookId || citation.pages.length === 0) {
    return (
      <span className={cn(chip, 'border-line text-muted')} title={t('citation.unavailable')}>
        {label}
      </span>
    )
  }
  return (
    <>
      <button
        type="button"
        aria-haspopup="dialog"
        title={t('citation.open', { pages, book: citation.pdf })}
        className={cn(chip, 'border-line-strong bg-surface text-ink hover:bg-ink/6')}
        onClick={() => setOpen(true)}
      >
        {label}
      </button>
      <PageDialog
        open={open}
        onOpenChange={setOpen}
        book={citation.pdf}
        pages={citation.pages.map((page) => ({ page, src: bookPageUrl(bookId, page) }))}
      />
    </>
  )
}
