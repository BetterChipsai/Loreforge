import { X } from 'lucide-react'
import { Popover } from 'radix-ui'
import { useId, useMemo, useRef } from 'react'
import { useTranslation } from 'react-i18next'

import type { PinView } from '@/api/maps'
import { AssetImage } from '@/components/assets/AssetImage'
import { RichText, type RichTextContext } from '@/components/RichText'
import { Button } from '@/components/ui/button'
import type { Measurable } from '@/maps/anchors'

/**
 * A pin's or an area's own label and description, for one that leads nowhere the viewer can follow
 * (SPEC §8, ADR-135). Anchored at the pin, or at the point clicked inside an area, and following it
 * while the map moves. Escape or the close button closes it and puts focus back on the pin or the
 * area's label chip; a click elsewhere just closes it.
 */
export function PartPopover({
  part,
  anchor,
  returnFocusTo,
  context,
  onClose,
}: {
  /** A pin or an area (they share these fields). */
  part: Pick<PinView, 'label' | 'description'>
  /** What it points at: the pin's element, an area's chip, or the point clicked in an area. */
  anchor: Measurable
  /** The element that had the keyboard, focused again on a close the keyboard asked for. */
  returnFocusTo: HTMLElement
  context: RichTextContext
  onClose: () => void
}) {
  const { t } = useTranslation()
  const titleId = useId()
  const virtualRef = useMemo(() => ({ current: anchor }), [anchor])
  // Only a close the keyboard asked for returns focus; a click elsewhere keeps it there.
  const returnFocus = useRef(false)
  return (
    <Popover.Root
      open
      onOpenChange={(open) => {
        if (!open) onClose()
      }}
    >
      <Popover.Anchor virtualRef={virtualRef} />
      <Popover.Portal>
        <Popover.Content
          aria-labelledby={titleId}
          side="top"
          sideOffset={12}
          collisionPadding={12}
          updatePositionStrategy="always"
          hideWhenDetached
          onEscapeKeyDown={() => {
            returnFocus.current = true
          }}
          onCloseAutoFocus={(event) => {
            event.preventDefault()
            if (returnFocus.current) returnFocusTo.focus()
          }}
          className="z-50 flex w-80 max-w-[calc(100vw-2rem)] flex-col gap-2 rounded-md border border-line bg-surface p-4 text-ink shadow-popover data-[state=open]:animate-fade-in"
        >
          <div className="flex items-start justify-between gap-3">
            <h2 id={titleId} className="pt-1 font-serif text-lg font-semibold">
              {part.label}
            </h2>
            <Popover.Close asChild>
              <Button
                variant="ghost"
                size="icon"
                className="-mt-1 -mr-2 size-8 shrink-0"
                aria-label={t('common.close')}
                onClick={() => {
                  returnFocus.current = true
                }}
              >
                <X aria-hidden />
              </Button>
            </Popover.Close>
          </div>
          <RichText doc={part.description} context={context} />
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  )
}

/**
 * The preview card for a pin or an area linking to a page the viewer can see (SPEC §8: title,
 * summary, portrait), on hover only: on touch screens a tap opens the page instead. For areas it
 * shows over the label chip, never over the fill, which can cover most of the map. It repeats what
 * the page shows, so it stays out of the way of screen readers and the pointer.
 */
export function PartHoverCard({
  part,
  element,
  onClose,
}: {
  part: Pick<PinView, 'linkPage'>
  element: HTMLElement
  onClose: () => void
}) {
  const anchor = useMemo(() => ({ current: element }), [element])
  const page = part.linkPage
  if (!page) return null
  return (
    <Popover.Root
      open
      onOpenChange={(open) => {
        if (!open) onClose()
      }}
    >
      <Popover.Anchor virtualRef={anchor} />
      <Popover.Portal>
        <Popover.Content
          aria-hidden
          side="top"
          sideOffset={12}
          collisionPadding={12}
          updatePositionStrategy="always"
          hideWhenDetached
          onOpenAutoFocus={(event) => event.preventDefault()}
          onCloseAutoFocus={(event) => event.preventDefault()}
          className="pointer-events-none z-50 w-72 rounded-md border border-line bg-surface p-3 font-sans text-sm text-ink shadow-popover data-[state=open]:animate-fade-in"
        >
          {page.image ? (
            <AssetImage
              assetId={page.image.assetId}
              variant="thumb"
              loading="eager"
              alt=""
              className="mb-2 h-36 w-full rounded-sm object-cover"
            />
          ) : null}
          <p className="font-serif text-base font-semibold">{page.title}</p>
          {page.summary ? <p className="mt-1 text-muted">{page.summary}</p> : null}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  )
}
