import { Loader, MessageSquarePlus, SearchX, Send } from 'lucide-react'
import {
  type KeyboardEvent,
  memo,
  type ReactNode,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
} from 'react'
import { useTranslation } from 'react-i18next'

import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'

import { ApiRequestError, type RagTurn } from './api/client'
import { CitedText } from './CitedText'
import type { Say } from './commands'
import { useRagErrorMessage } from './errors'
import { RollCard } from './RollCard'
import { SuggestionCard } from './SuggestionCard'
import { type ChatEntry, useChat } from './useChat'

/** The longest message the server takes. */
export const MAX_MESSAGE = 2000

/** Whole seconds since `since`, ticking while it is set. */
function useElapsedSeconds(since: number | null): number {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    if (since === null) return
    const timer = setInterval(() => setNow(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [since])
  return since === null ? 0 : Math.max(0, Math.floor((now - since) / 1000))
}

/**
 * Ask: a conversation with the library. Answers can take minutes when the language model writes
 * them, so the wait shows its time and can be cancelled. Everything the service says is shown as
 * plain text.
 */
export function AskPanel({
  ready,
  onViewEntry,
}: {
  ready: boolean
  onViewEntry: (entityId: string) => void
}) {
  const { t } = useTranslation('rag')
  const chat = useChat()
  const [draft, setDraft] = useState('')
  const seconds = useElapsedSeconds(chat.pendingSince)
  const headingId = useId()
  const end = useRef<HTMLDivElement>(null)
  const waiting = chat.pendingSince !== null
  const count = chat.entries.length

  // Keep the newest entry in view (not on the first render: the page shouldn't jump).
  useEffect(() => {
    if (count > 0) end.current?.scrollIntoView?.({ block: 'nearest' })
  }, [count])

  // Stable for as long as the conversation is, so the entries on screen aren't rendered again by
  // every keystroke and every second of a wait.
  const { send } = chat
  const say: Say = useCallback((message, label) => void send(message, label), [send])

  const submit = () => {
    const text = draft.trim()
    if (!ready || waiting || !text) return
    setDraft('')
    void chat.send(text)
  }

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault()
      submit()
    }
  }

  return (
    <section aria-labelledby={headingId} className="flex flex-col gap-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex flex-col gap-1">
          <h2 id={headingId} className="font-serif text-xl font-semibold">
            {t('chat.title')}
          </h2>
          <p className="max-w-[68ch] text-muted">{t('chat.intro')}</p>
        </div>
        <Button size="sm" onClick={chat.reset}>
          <MessageSquarePlus aria-hidden />
          {t('chat.newChat')}
        </Button>
      </div>

      {count === 0 ? <p className="max-w-[68ch] text-sm text-muted">{t('chat.examples')}</p> : null}
      <div role="log" aria-label={t('chat.log')} className="flex flex-col gap-4">
        {chat.entries.map((entry) => (
          <Entry key={entry.id} entry={entry} onSay={say} onViewEntry={onViewEntry} busy={waiting} />
        ))}
      </div>
      <div ref={end} />

      {waiting ? (
        <div className="flex flex-wrap items-center gap-3">
          <p role="status" className="flex items-center gap-2 text-sm text-muted">
            <Loader className="size-4 animate-spin motion-reduce:animate-none" aria-hidden />
            {t('chat.thinking')}{' '}
            <span aria-hidden className="tabular-nums">
              {t('chat.seconds', { seconds })}
            </span>
          </p>
          <Button size="sm" onClick={chat.cancel}>
            {t('chat.cancel')}
          </Button>
        </div>
      ) : null}

      <form
        className="flex flex-col gap-2"
        onSubmit={(event) => {
          event.preventDefault()
          submit()
        }}
      >
        <Field label={t('chat.message')} hint={ready ? t('chat.hint') : t('notReady')}>
          <textarea
            className="min-h-20 w-full rounded-sm border border-control-border bg-surface px-3 py-2 text-base text-ink disabled:cursor-not-allowed disabled:opacity-60"
            value={draft}
            maxLength={MAX_MESSAGE}
            rows={3}
            disabled={!ready}
            onChange={(event) => setDraft(event.target.value)}
            onKeyDown={onKeyDown}
          />
        </Field>
        <div>
          <Button type="submit" variant="primary" disabled={!ready || waiting || !draft.trim()}>
            <Send aria-hidden />
            {t('chat.send')}
          </Button>
        </div>
      </form>
    </section>
  )
}

/** One entry of the transcript. Rendered again only when what it is given changes. */
const Entry = memo(function Entry({
  entry,
  onSay,
  onViewEntry,
  busy,
}: {
  entry: ChatEntry
  onSay: Say
  onViewEntry: (entityId: string) => void
  busy: boolean
}) {
  const { t } = useTranslation('rag')
  const toMessage = useRagErrorMessage()
  switch (entry.kind) {
    case 'question':
      return (
        <div className="flex max-w-[85%] flex-col gap-1 self-end rounded-sm border border-line bg-surface px-3 py-2">
          <p className="text-xs font-medium text-muted">{t('chat.you')}</p>
          <p className="break-words whitespace-pre-wrap">{entry.text}</p>
        </div>
      )
    case 'turn':
      return (
        <div className="flex flex-col gap-2">
          <p className="text-xs font-medium text-muted">{t('chat.assistant')}</p>
          <Turn turn={entry.turn} onSay={onSay} onViewEntry={onViewEntry} busy={busy} />
        </div>
      )
    case 'error':
      return (
        <Alert tone="error">
          {entry.error instanceof ApiRequestError && entry.error.code === 'busy'
            ? t('chat.busy')
            : toMessage(entry.error)}
        </Alert>
      )
    case 'cancelled':
      return <p className="text-sm text-muted">{t('chat.cancelled')}</p>
  }
})

function NotInLibrary({ children }: { children: ReactNode }) {
  const { t } = useTranslation('rag')
  return (
    <div className="flex flex-col gap-1 rounded-sm border border-line-strong px-3 py-2">
      <p className="flex items-center gap-1.5 text-sm font-medium">
        <SearchX className="size-4 shrink-0 text-muted" aria-hidden />
        {t('chat.notInLibrary')}
      </p>
      {children}
    </div>
  )
}

function Turn({
  turn,
  onSay,
  onViewEntry,
  busy,
}: {
  turn: RagTurn
  onSay: Say
  onViewEntry: (entityId: string) => void
  busy: boolean
}) {
  const { t } = useTranslation('rag')
  switch (turn.mode) {
    case 'answer':
      return turn.kind === 'notFound' ? (
        <NotInLibrary>
          <CitedText text={turn.text} sources={turn.sources} className="text-muted" />
        </NotInLibrary>
      ) : (
        <CitedText text={turn.text} sources={turn.sources} />
      )
    case 'suggestion':
      return (
        <div className="flex flex-col gap-3">
          {turn.kind === 'notFound' ? (
            <NotInLibrary>
              <p className="whitespace-pre-wrap text-muted">{turn.reply}</p>
            </NotInLibrary>
          ) : (
            <p className="whitespace-pre-wrap">{turn.reply}</p>
          )}
          {turn.suggestions.length > 0 ? (
            <ul aria-label={t('suggestion.list')} className="flex flex-col gap-2">
              {turn.suggestions.map((suggestion) => (
                <li key={suggestion.id}>
                  <SuggestionCard suggestion={suggestion} onView={onViewEntry} />
                </li>
              ))}
            </ul>
          ) : null}
          {turn.roll ? <RollCard roll={turn.roll} onSay={onSay} disabled={busy} /> : null}
        </div>
      )
    case 'roll':
      return <RollCard roll={turn} onSay={onSay} disabled={busy} />
  }
}
