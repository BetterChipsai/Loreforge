import { Check, CircleAlert, Clock, X } from 'lucide-react'
import { useEffect, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type ConfirmView, useConfirmAction, useDeclineAction } from '@/api/assistant'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { useErrorMessage } from '@/lib/errors'

/**
 * A change the assistant proposed that the DM must click (ADR-150). The description is the
 * server's own words, built from templates and wiki titles, and shows as plain text. Confirm and
 * Decline are the only way the change happens: nothing the model says does it. Only the DM's own
 * view ever gets one (the server sends none to anyone else; this is a second belt).
 */
export function ConfirmCard({
  conversationId,
  actionId,
  confirm,
  superseded = false,
  onAnswered,
}: {
  conversationId: string
  actionId: string
  confirm: ConfirmView
  /** A newer message was sent after this card, so the server has let it expire. */
  superseded?: boolean
  /** Called after Confirm or Decline got its answer, so the page can put focus back in the message box. */
  onAnswered?: () => void
}) {
  const { t, i18n } = useTranslation('assistant')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const titleId = useId()
  const descId = useId()
  const confirmAction = useConfirmAction()
  const declineAction = useDeclineAction()
  const [answered, setAnswered] = useState<ConfirmView | null>(null)
  const [error, setError] = useState<unknown>(null)
  // The time ran out while the card was on screen: no click can work any more, so say so now.
  const [lapsed, setLapsed] = useState(() => confirm.expiresAt <= Date.now())
  const pressed = useRef<HTMLButtonElement | null>(null)
  const confirmButton = useRef<HTMLButtonElement>(null)
  const declineButton = useRef<HTMLButtonElement>(null)

  const pending = (answered ?? confirm).state === 'pending'
  const expiresAt = confirm.expiresAt
  useEffect(() => {
    if (!pending) return
    const wait = Math.min(2_147_483_647, Math.max(0, expiresAt - Date.now()))
    const timer = setTimeout(() => setLapsed(true), wait)
    return () => clearTimeout(timer)
  }, [pending, expiresAt])

  // A failed answer leaves the card as it was: keep the keyboard on the button that was pressed so
  // the DM can try again.
  useEffect(() => {
    if (error) pressed.current?.focus()
  }, [error])

  if (!scope.isDm) return null

  const shown = answered ?? confirm
  let state: 'pending' | 'confirmed' | 'declined' | 'expired' | 'superseded' | 'failed' = shown.state
  if (shown.state === 'pending') {
    if (superseded) state = 'superseded'
    else if (lapsed) state = 'expired'
  } else if (shown.state === 'expired' && shown.outcome === 'superseded') {
    state = 'superseded'
  }
  const busy = confirmAction.isPending || declineAction.isPending

  const answer = (action: typeof confirmAction, button: HTMLButtonElement | null) => {
    if (busy) return
    pressed.current = button
    setError(null)
    action.mutate(
      { conversationId, actionId },
      {
        onSuccess: (card) => {
          if (card.confirm) setAnswered(card.confirm)
          onAnswered?.()
        },
        onError: (caught) => {
          setError(caught)
        },
      },
    )
  }

  if (state !== 'pending') {
    const Icon =
      state === 'confirmed'
        ? Check
        : state === 'expired' || state === 'superseded'
          ? Clock
          : state === 'declined'
            ? X
            : CircleAlert
    let word: string = t(`confirm.state.${state}`)
    if (state === 'failed') {
      const outcome = shown.outcome
      // The two expiry outcomes belong to expired cards, never to a failed one.
      const reason = !outcome || outcome === 'superseded' || outcome === 'timeout' ? 'internal' : outcome
      // A change cut off by a restart may or may not have been applied: do not say it was not.
      if (reason === 'unknown') word = t('confirm.state.unknown')
      word = word + ' ' + t(`confirm.failed.${reason}`)
    }
    return (
      <p
        tabIndex={-1}
        data-card-id={actionId}
        className="flex items-start gap-2 text-sm text-muted outline-none [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0"
      >
        <Icon aria-hidden />
        <span className="min-w-0 break-words">
          {word} {shown.description}
        </span>
      </p>
    )
  }

  return (
    <article
      aria-labelledby={titleId}
      data-card-id={actionId}
      className="flex max-w-[85%] flex-col gap-2 rounded-sm border border-line-strong bg-surface p-3"
    >
      <p role="status" className="sr-only">
        {t('confirm.waiting')}
      </p>
      <h3 id={titleId} className="font-serif text-lg font-semibold">
        {t('confirm.title')}
      </h3>
      <p id={descId} className="break-words whitespace-pre-wrap">
        {shown.description}
      </p>
      <p className="text-sm text-muted">
        {t('confirm.expires', {
          time: new Intl.DateTimeFormat(i18n.language, { timeStyle: 'short' }).format(
            new Date(shown.expiresAt),
          ),
        })}{' '}
        {t('confirm.hint')}
      </p>
      {error ? <Alert tone="error">{toMessage(error).message}</Alert> : null}
      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          variant="primary"
          aria-describedby={descId}
          ref={confirmButton}
          aria-disabled={busy || undefined}
          className="aria-disabled:opacity-50"
          onClick={() => answer(confirmAction, confirmButton.current)}
        >
          {t('confirm.confirm')}
        </Button>
        <Button
          size="sm"
          aria-describedby={descId}
          ref={declineButton}
          aria-disabled={busy || undefined}
          className="aria-disabled:opacity-50"
          onClick={() => answer(declineAction, declineButton.current)}
        >
          {t('confirm.decline')}
        </Button>
      </div>
    </article>
  )
}
