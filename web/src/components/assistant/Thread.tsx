import { RagStepCard } from '@rag-module'
import { Loader } from 'lucide-react'
import { Fragment, type ReactNode, useEffect, useLayoutEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'

import type { ChatMessage } from '@/api/assistant'

import { ConfirmCard } from './ConfirmCard'
import { plainText } from './plainText'
import { StepLine } from './StepLine'
import { TargetLink } from './TargetLink'
import type { LiveTurn } from './useTurn'

/** What shows in the thread: the stored messages, then the turn being streamed. */
export function Thread({
  messages,
  live,
  stillAnswering,
  conversationId,
  onAnswered,
  onSay,
  busy = false,
}: {
  conversationId: string
  /** Focus goes back to the message box after a card was answered. */
  onAnswered?: () => void
  /** Sends a protocol command from a Sourcebooks card (roll again) as the next message. */
  onSay?: ((message: string) => void) | undefined
  /** An answer is being written: a card's buttons wait. */
  busy?: boolean
  messages: ChatMessage[]
  live: LiveTurn | null
  /** An answer runs on the server that this tab isn't streaming. */
  stillAnswering: boolean
}) {
  const { t } = useTranslation('assistant')
  const end = useRef<HTMLDivElement>(null)
  const count =
    messages.length + (live ? 1 + live.steps.length + live.confirms.length + (live.text ? 1 : 0) : 0)
  const first = useRef(true)
  const log = useRef<HTMLDivElement>(null)
  // The card that holds the keyboard, so the stored row that replaces an overlay card (a new
  // element: the old one is removed) can take it over instead of dropping it on the page.
  const held = useRef<string | null>(null)

  // Keep the newest line in view, but don't move the page when it first opens.
  useEffect(() => {
    if (first.current) {
      first.current = false
      return
    }
    end.current?.scrollIntoView?.({ block: 'nearest' })
  }, [count])

  useLayoutEffect(() => {
    const id = held.current
    if (!id) return
    const active = document.activeElement
    if (active && active !== document.body && log.current?.contains(active)) return
    const card = [...(log.current?.querySelectorAll<HTMLElement>('[data-card-id]') ?? [])].find(
      (node) => node.dataset.cardId === id,
    )
    if (!card) return
    held.current = null
    ;(card.querySelector<HTMLElement>('button:not([aria-disabled])') ?? card).focus()
  })

  const last = messages[messages.length - 1]
  // Once the stored rows hold this turn's question and something after it, they are the answer and
  // the overlay steps aside in the same render (nothing shows twice).
  const questionAt = live ? storedQuestion(messages, live) : -1
  const settled = questionAt >= 0 && questionAt < messages.length - 1
  const overlay = settled ? null : live
  // The server stores the question when the turn starts: don't show it twice if it was read already.
  const showQuestion = overlay && !(last?.role === 'user' && last.text === overlay.userText)

  let status: ReactNode = null
  if (overlay) {
    if (overlay.position === 0) {
      // A player hears only that they wait: the server never tells them their place in line.
      status = t('waitingPlain')
    } else if (overlay.position !== null) {
      const ahead = Math.max(0, overlay.position - 1)
      status = ahead === 0 ? t('waitingNext') : t('waiting', { count: ahead })
    } else if (!overlay.text) {
      status = t('thinking')
    }
  } else if (stillAnswering && !live) {
    status = t('stillAnswering')
  }

  return (
    <div
      ref={log}
      onFocusCapture={(event) => {
        held.current =
          (event.target as HTMLElement).closest<HTMLElement>('[data-card-id]')?.dataset.cardId ?? null
      }}
      onBlurCapture={(event) => {
        // Focus that moved somewhere on purpose is not ours to bring back; one that vanished is.
        if (event.relatedTarget) held.current = null
      }}
      role="log"
      aria-label={t('thread')}
      aria-busy={Boolean(overlay) || stillAnswering}
      className="flex flex-col gap-3"
    >
      {messages.map((message, index) => (
        <Line
          key={message.id}
          message={message}
          conversationId={conversationId}
          superseded={
            messages.slice(index + 1).some((later) => later.role === 'user') ||
            (overlay !== null && questionAt < 0)
          }
          onAnswered={onAnswered}
          onSay={onSay}
          busy={busy}
        />
      ))}
      {showQuestion ? <Question text={overlay.userText} /> : null}
      {overlay?.steps.map((step, index) => (
        <Fragment key={index}>
          <StepLine step={step} />
          <RagStepCard step={step} onSay={onSay} busy={busy} />
        </Fragment>
      ))}
      {overlay?.confirms
        .filter((card) => !messages.some((message) => message.id === card.id))
        .map((card) => (
          <ConfirmCard
            key={card.id}
            conversationId={conversationId}
            actionId={card.id}
            confirm={card.confirm}
            onAnswered={onAnswered}
          />
        ))}
      {overlay?.text ? <Answer text={overlay.text} streaming /> : null}
      {status ? (
        <p role="status" className="flex items-center gap-2 text-sm text-muted">
          <Loader className="size-4 animate-spin motion-reduce:animate-none" aria-hidden />
          {status}
        </p>
      ) : null}
      <div ref={end} />
    </div>
  )
}

/** Where the stored rows hold the question of `live`, looking only past what was stored before it was sent; -1 when they don't. */
function storedQuestion(messages: ChatMessage[], live: LiveTurn): number {
  const from = live.afterId ? messages.findIndex((message) => message.id === live.afterId) + 1 : 0
  for (let index = messages.length - 1; index >= from; index--) {
    const message = messages[index]
    if (message?.role === 'user' && message.text === live.userText) return index
  }
  return -1
}

function Line({
  message,
  conversationId,
  superseded,
  onAnswered,
  onSay,
  busy,
}: {
  message: ChatMessage
  conversationId: string
  superseded: boolean
  onAnswered: (() => void) | undefined
  onSay: ((message: string) => void) | undefined
  busy: boolean
}) {
  const { t } = useTranslation('assistant')
  if (message.role === 'action')
    return message.confirm ? (
      <ConfirmCard
        conversationId={conversationId}
        actionId={message.id}
        confirm={message.confirm}
        superseded={superseded}
        onAnswered={onAnswered}
      />
    ) : null
  if (message.role === 'step')
    return message.step ? (
      <>
        <StepLine step={message.step} />
        <RagStepCard step={message.step} onSay={onSay} busy={busy} />
      </>
    ) : null
  if (message.role === 'user') return <Question text={message.text} />
  return (
    <>
      {message.text ? <Answer text={message.text} parts={message.parts} /> : null}
      {message.status === 'interrupted' ? <p className="text-sm text-muted">{t('interrupted')}</p> : null}
    </>
  )
}

function Question({ text }: { text: string }) {
  const { t } = useTranslation('assistant')
  return (
    <div className="flex max-w-[85%] flex-col gap-1 self-end rounded-sm border border-line bg-surface px-3 py-2">
      <p className="text-xs font-medium text-muted">{t('you')}</p>
      <p className="break-words whitespace-pre-wrap">{text}</p>
    </div>
  )
}

/**
 * The model's words. A stored answer comes in parts from the server, which links a page or map only
 * while the viewer can see it (ADR-160); a live one is plain text until it is stored.
 */
function Answer({
  text,
  parts,
  streaming = false,
}: {
  text: string
  parts?: ChatMessage['parts']
  streaming?: boolean
}) {
  const { t } = useTranslation('assistant')
  return (
    <div className="flex max-w-[85%] flex-col gap-1">
      <p className="text-xs font-medium text-muted">{t('assistant')}</p>
      <p className="break-words whitespace-pre-wrap">
        {parts
          ? parts.map((part, index) =>
              part.type === 'link' ? (
                <TargetLink key={index} link={part.link}>
                  {part.text}
                </TargetLink>
              ) : (
                <Fragment key={index}>{part.text}</Fragment>
              ),
            )
          : plainText(text, streaming)}
      </p>
    </div>
  )
}
