import { Loader } from 'lucide-react'
import { type ReactNode, useEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'

import type { ChatMessage } from '@/api/assistant'

import { plainText } from './plainText'
import { StepLine } from './StepLine'
import type { LiveTurn } from './useTurn'

/** What shows in the thread: the stored messages, then the turn being streamed. */
export function Thread({
  messages,
  live,
  stillAnswering,
}: {
  messages: ChatMessage[]
  live: LiveTurn | null
  /** An answer runs on the server that this tab isn't streaming. */
  stillAnswering: boolean
}) {
  const { t } = useTranslation('assistant')
  const end = useRef<HTMLDivElement>(null)
  const count = messages.length + (live ? 1 + live.steps.length + (live.text ? 1 : 0) : 0)
  const first = useRef(true)

  // Keep the newest line in view, but don't move the page when it first opens.
  useEffect(() => {
    if (first.current) {
      first.current = false
      return
    }
    end.current?.scrollIntoView?.({ block: 'nearest' })
  }, [count])

  const last = messages[messages.length - 1]
  // The server stores the question when the turn starts: don't show it twice if it was read already.
  const showQuestion = live && !(last?.role === 'user' && last.text === live.userText)

  let status: ReactNode = null
  if (live) {
    if (live.position !== null) {
      const ahead = Math.max(0, live.position - 1)
      status = ahead === 0 ? t('waitingNext') : t('waiting', { count: ahead })
    } else if (!live.text) {
      status = t('thinking')
    }
  } else if (stillAnswering) {
    status = t('stillAnswering')
  }

  return (
    <div
      role="log"
      aria-label={t('thread')}
      aria-busy={Boolean(live) || stillAnswering}
      className="flex flex-col gap-3"
    >
      {messages.map((message) => (
        <Line key={message.id} message={message} />
      ))}
      {showQuestion ? <Question text={live.userText} /> : null}
      {live?.steps.map((step, index) => (
        <StepLine key={index} step={step} />
      ))}
      {live?.text ? <Answer text={live.text} /> : null}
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

function Line({ message }: { message: ChatMessage }) {
  const { t } = useTranslation('assistant')
  if (message.role === 'step') return message.step ? <StepLine step={message.step} /> : null
  if (message.role === 'user') return <Question text={message.text} />
  return (
    <>
      {message.text ? <Answer text={message.text} /> : null}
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

/** The model's words, as plain text. */
function Answer({ text }: { text: string }) {
  const { t } = useTranslation('assistant')
  return (
    <div className="flex max-w-[85%] flex-col gap-1">
      <p className="text-xs font-medium text-muted">{t('assistant')}</p>
      <p className="break-words whitespace-pre-wrap">{plainText(text)}</p>
    </div>
  )
}
