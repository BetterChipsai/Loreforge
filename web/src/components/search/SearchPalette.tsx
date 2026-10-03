import { useNavigate } from '@tanstack/react-router'
import { Search } from 'lucide-react'
import { Dialog } from 'radix-ui'
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { pageHref, type SearchHit } from '@/api/content'
import { Button } from '@/components/ui/button'

import { SearchPanel } from './SearchPanel'
import { isApplePlatform, isSearchShortcut, shortcutAria } from './shortcut'

/**
 * The search palette (SPEC §7): the header's "Search…" button, or Ctrl+K (Cmd+K on Apple
 * keyboards) anywhere in the app, opens a dialog that finds pages by title and then by text.
 * Esc closes it and returns focus to where it was; picking a result opens that page.
 */
export function SearchPalette() {
  const { t } = useTranslation('search')
  const navigate = useNavigate()
  const [open, setOpen] = useState(false)
  const [apple] = useState(isApplePlatform)
  const input = useRef<HTMLInputElement>(null)
  // Opened by the shortcut: where focus goes back to (Radix would pick the header button).
  const returnTo = useRef<HTMLElement | null>(null)
  const picked = useRef(false)

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (!isSearchShortcut(event, apple)) return
      event.preventDefault()
      if (open) {
        input.current?.focus()
        input.current?.select()
        return
      }
      returnTo.current = document.activeElement instanceof HTMLElement ? document.activeElement : null
      setOpen(true)
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [apple, open])

  function pick(hit: SearchHit) {
    picked.current = true
    setOpen(false)
    void navigate(pageHref(hit))
  }

  return (
    <Dialog.Root open={open} onOpenChange={setOpen}>
      <Dialog.Trigger asChild>
        <Button
          variant="ghost"
          size="icon"
          aria-keyshortcuts={shortcutAria(apple)}
          className="md:h-9 md:w-full md:max-w-72 md:justify-start md:border md:border-control-border md:bg-surface md:px-3 md:font-normal md:text-muted md:hover:bg-bg"
          onClick={() => {
            returnTo.current = null
          }}
        >
          <Search aria-hidden />
          <span className="sr-only md:not-sr-only">{t('open')}</span>
          <kbd
            aria-hidden
            className="ml-auto hidden rounded-sm border border-line px-1.5 font-sans text-xs text-muted md:inline"
          >
            {apple ? '⌘K' : t('shortcut')}
          </kbd>
        </Button>
      </Dialog.Trigger>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-40 bg-black/40 data-[state=open]:animate-fade-in" />
        <Dialog.Content
          aria-describedby={undefined}
          onOpenAutoFocus={(event) => {
            event.preventDefault()
            input.current?.focus()
          }}
          onCloseAutoFocus={(event) => {
            const target = returnTo.current
            returnTo.current = null
            if (picked.current) {
              // The page that opens takes focus (the root route moves it to the main landmark).
              picked.current = false
              event.preventDefault()
              document.getElementById('main')?.focus({ preventScroll: true })
            } else if (target?.isConnected) {
              event.preventDefault()
              target.focus()
            }
          }}
          className="fixed inset-0 z-50 flex flex-col bg-surface text-ink focus:outline-none data-[state=open]:animate-fade-in sm:inset-auto sm:top-[12vh] sm:left-1/2 sm:max-h-[76dvh] sm:w-[min(40rem,calc(100vw-2rem))] sm:-translate-x-1/2 sm:rounded-md sm:border sm:border-line sm:shadow-popover"
        >
          <Dialog.Title className="sr-only">{t('title')}</Dialog.Title>
          <SearchPanel inputRef={input} onPick={pick} />
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  )
}
