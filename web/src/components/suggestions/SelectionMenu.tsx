import { Dices, Lightbulb } from 'lucide-react'
import { Popover } from 'radix-ui'
import { type RefObject, useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { Button } from '@/components/ui/button'

import { blockIndexOf, type CapturedSelection, type SuggestionMode } from './selection'

/** Whether `node` is inside a form control or an editor, where a selection is typing, not reading. */
function inControl(node: Node | null): boolean {
  const element = node instanceof Element ? node : node?.parentElement
  return Boolean(element?.closest('input, textarea, select, [contenteditable="true"]'))
}

/**
 * The menu next to text the DM highlights in `region`: "Suggest skill and DC" and "Suggest
 * knowledge after roll" (ADR-156). `body` wraps the page's rendered text, so the reveal can go
 * right after the block the selection ends in. Every selection is also handed to `onCapture`, so
 * the page's own button can use the last one after a tap moved the focus away.
 */
export function SelectionMenu({
  region,
  body,
  hidden,
  onCapture,
  onPick,
}: {
  region: RefObject<HTMLElement | null>
  body: RefObject<HTMLElement | null>
  hidden: boolean
  onCapture: (selection: CapturedSelection) => void
  onPick: (mode: SuggestionMode, selection: CapturedSelection) => void
}) {
  const { t } = useTranslation('suggestions')
  const [selection, setSelection] = useState<CapturedSelection | null>(null)
  const range = useRef<Range | null>(null)
  // The anchor the menu is placed against: the live range, so it follows scrolling.
  const anchor = useRef({
    getBoundingClientRect: () => range.current?.getBoundingClientRect() ?? new DOMRect(),
  })

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined
    const read = () => {
      const current = document.getSelection()
      const root = region.current
      if (!current || current.isCollapsed || current.rangeCount === 0 || !root) {
        range.current = null
        setSelection(null)
        return
      }
      const first = current.getRangeAt(0)
      const text = current.toString().trim()
      if (
        !text ||
        !root.contains(first.commonAncestorContainer) ||
        inControl(first.commonAncestorContainer)
      ) {
        range.current = null
        setSelection(null)
        return
      }
      range.current = first.cloneRange()
      const captured = {
        text,
        blockIndex: blockIndexOf(body.current?.firstElementChild, current.focusNode),
      }
      onCapture(captured)
      setSelection(captured)
    }
    // While a drag extends the selection, wait for it to settle.
    const onChange = () => {
      clearTimeout(timer)
      timer = setTimeout(read, 200)
    }
    document.addEventListener('selectionchange', onChange)
    return () => {
      clearTimeout(timer)
      document.removeEventListener('selectionchange', onChange)
    }
  }, [region, body, onCapture])

  const pick = (mode: SuggestionMode) => {
    if (!selection) return
    onPick(mode, selection)
    setSelection(null)
  }

  return (
    <Popover.Root
      open={Boolean(selection) && !hidden}
      onOpenChange={(open) => {
        if (!open) setSelection(null)
      }}
    >
      <Popover.Anchor virtualRef={anchor} />
      <Popover.Portal>
        <Popover.Content
          side="top"
          sideOffset={8}
          collisionPadding={8}
          // The highlighted text keeps the focus: moving it would drop the selection.
          onOpenAutoFocus={(event) => event.preventDefault()}
          onCloseAutoFocus={(event) => event.preventDefault()}
          className="z-40 rounded-md border border-line bg-surface p-1 text-ink shadow-popover data-[state=open]:animate-fade-in"
        >
          <div role="toolbar" aria-label={t('menu.label')} className="flex flex-wrap gap-1">
            <Button
              variant="ghost"
              size="sm"
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => pick('checks')}
            >
              <Dices aria-hidden />
              {t('menu.checks')}
            </Button>
            <Button
              variant="ghost"
              size="sm"
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => pick('knowledge')}
            >
              <Lightbulb aria-hidden />
              {t('menu.knowledge')}
            </Button>
          </div>
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  )
}
