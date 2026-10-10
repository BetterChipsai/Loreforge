import { ExternalLink, X } from 'lucide-react'
import { Dialog } from 'radix-ui'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { Button } from '@/components/ui/button'

import { SourceImage } from './SourceImage'

export interface PageImage {
  page: number
  src: string
}

/**
 * Pages of a book as printed, one at a time, in a dialog wide enough to read them (the app's
 * standard dialog is sized for forms).
 */
export function PageDialog({
  open,
  onOpenChange,
  book,
  pages,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  /** The book's file name, as cited. */
  book: string
  pages: readonly PageImage[]
}) {
  const { t } = useTranslation('rag')
  const { t: tc } = useTranslation()
  const [index, setIndex] = useState(0)
  const current = pages[Math.min(index, pages.length - 1)]

  return (
    <Dialog.Root open={open} onOpenChange={onOpenChange}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40 data-[state=open]:animate-fade-in" />
        <Dialog.Content
          aria-describedby={undefined}
          className="fixed top-1/2 left-1/2 z-50 flex max-h-[calc(100dvh-2rem)] w-[min(60rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 flex-col gap-3 rounded-md border border-line bg-surface p-5 text-ink shadow-popover focus:outline-none data-[state=open]:animate-fade-in"
        >
          <Dialog.Title className="pr-10 font-serif text-lg font-semibold break-words">{book}</Dialog.Title>
          {pages.length > 1 ? (
            <div role="group" aria-label={t('page.choose')} className="flex flex-wrap gap-1">
              {pages.map((page, position) => (
                <Button
                  key={page.page}
                  size="sm"
                  variant={position === index ? 'primary' : 'secondary'}
                  aria-pressed={position === index}
                  onClick={() => setIndex(position)}
                >
                  {t('page.pageButton', { page: page.page })}
                </Button>
              ))}
            </div>
          ) : null}
          {current ? (
            <>
              {/* The page fits the dialog (nothing to scroll); the new tab shows it full size. */}
              <SourceImage
                key={current.src}
                src={current.src}
                alt={t('page.alt', { page: current.page, book })}
                imageClassName="max-h-[65dvh] w-auto object-contain"
              />
              <a
                href={current.src}
                target="_blank"
                rel="noopener"
                className="inline-flex items-center gap-1.5 self-start text-sm text-verdigris underline underline-offset-4"
              >
                <ExternalLink className="size-4" aria-hidden />
                {t('page.openInTab')}
              </a>
            </>
          ) : null}
          <Dialog.Close asChild>
            <Button
              variant="ghost"
              size="icon"
              className="absolute top-3 right-3"
              aria-label={tc('common.close')}
            >
              <X aria-hidden />
            </Button>
          </Dialog.Close>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  )
}
