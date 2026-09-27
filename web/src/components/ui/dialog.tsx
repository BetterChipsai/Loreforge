import { X } from 'lucide-react'
import { Dialog as Primitive } from 'radix-ui'
import type { ReactNode, RefObject } from 'react'
import { useTranslation } from 'react-i18next'

import { Alert } from './alert'
import { Button } from './button'

export const Dialog = Primitive.Root
export const DialogTrigger = Primitive.Trigger
export const DialogClose = Primitive.Close

/**
 * A modal dialog. Focus starts on the first control of `children` (the close button comes last in
 * the DOM, though it is drawn top right). Dialogs opened without a `DialogTrigger` (from a menu,
 * for example) pass `returnFocusTo`, so focus goes back there when they close instead of to the
 * page body.
 */
export function DialogContent({
  title,
  description,
  children,
  returnFocusTo,
}: {
  title: string
  description?: string
  children: ReactNode
  returnFocusTo?: RefObject<HTMLElement | null>
}) {
  const { t } = useTranslation()
  return (
    <Primitive.Portal>
      <Primitive.Overlay className="fixed inset-0 z-40 bg-black/40 data-[state=open]:animate-fade-in" />
      <Primitive.Content
        // Without a description, tell Radix there is none (it otherwise warns).
        {...(description ? {} : { 'aria-describedby': undefined })}
        onCloseAutoFocus={(event) => {
          const target = returnFocusTo?.current
          if (target?.isConnected) {
            event.preventDefault()
            target.focus()
          }
        }}
        className="fixed top-1/2 left-1/2 z-50 w-[min(32rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 rounded-md border border-line bg-surface p-5 text-ink shadow-popover focus:outline-none data-[state=open]:animate-fade-in"
      >
        <Primitive.Title className="pr-10 font-serif text-lg font-semibold">{title}</Primitive.Title>
        {description ? (
          <Primitive.Description className="mt-2 text-sm text-muted">{description}</Primitive.Description>
        ) : null}
        <div className="mt-4">{children}</div>
        <Primitive.Close asChild>
          <Button
            variant="ghost"
            size="icon"
            className="absolute top-3 right-3"
            aria-label={t('common.close')}
          >
            <X aria-hidden />
          </Button>
        </Primitive.Close>
      </Primitive.Content>
    </Primitive.Portal>
  )
}

/**
 * A yes/no confirmation for actions that are hard to undo. If the action fails, the error shows
 * inside the dialog (the page behind it is hidden from assistive technology while it is open).
 */
export function ConfirmDialog({
  open,
  onOpenChange,
  title,
  description,
  confirmLabel,
  onConfirm,
  pending,
  error,
  returnFocusTo,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  title: string
  description: string
  confirmLabel: string
  onConfirm: () => void
  pending?: boolean
  error?: string | undefined
  returnFocusTo?: RefObject<HTMLElement | null>
}) {
  const { t } = useTranslation()
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent title={title} description={description} {...(returnFocusTo ? { returnFocusTo } : {})}>
        {error ? (
          <Alert tone="error" className="mb-4">
            {error}
          </Alert>
        ) : null}
        <div className="flex justify-end gap-2">
          <DialogClose asChild>
            <Button variant="secondary">{t('common.cancel')}</Button>
          </DialogClose>
          <Button variant="primary" onClick={onConfirm} disabled={pending}>
            {confirmLabel}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  )
}
