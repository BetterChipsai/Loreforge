import { Check, CircleAlert, Clock, X } from 'lucide-react'
import { useId, useState } from 'react'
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
  const { t } = useTranslation('assistant')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const titleId = useId()
  const descId = useId()
  const confirmAction = useConfirmAction()
  const declineAction = useDeclineAction()
  const [answered, setAnswered] = useState<ConfirmView | null>(null)
  const [error, setError] = useState<unknown>(null)

  if (!scope.isDm) return null

  const shown = answered ?? confirm
  const state = shown.state === 'pending' && superseded ? 'expired' : shown.state
  const busy = confirmAction.isPending || declineAction.isPending

  const answer = (action: typeof confirmAction) => {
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
      state === 'confirmed' ? Check : state === 'expired' ? Clock : state === 'declined' ? X : CircleAlert
    let word: string = t(`confirm.state.${state}`)
    if (state === 'failed') {
      const reason = shown.outcome ?? 'internal'
      // A change cut off by a restart may or may not have been applied: do not say it was not.
      if (reason === 'unknown') word = t('confirm.state.unknown')
      word = word + ' ' + t(`confirm.failed.${reason}`)
    }
    return (
      <p className="flex items-start gap-2 text-sm text-muted [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0">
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
        {t('confirm.expires', { time: new Date(shown.expiresAt).toLocaleTimeString() })} {t('confirm.hint')}
      </p>
      {error ? <Alert tone="error">{toMessage(error).message}</Alert> : null}
      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          variant="primary"
          aria-describedby={descId}
          disabled={busy}
          onClick={() => answer(confirmAction)}
        >
          {t('confirm.confirm')}
        </Button>
        <Button size="sm" aria-describedby={descId} disabled={busy} onClick={() => answer(declineAction)}>
          {t('confirm.decline')}
        </Button>
      </div>
    </article>
  )
}
