import { Send, Square } from 'lucide-react'
import { type KeyboardEvent, type RefObject, useEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'

import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'

/**
 * The message box. Enter sends, Shift+Enter starts a new line. While an answer is written the
 * button is Stop, and the box waits. The draft lives in `value`, owned by the page, so a refused
 * message can come back.
 */
export function Composer({
  value,
  onChange,
  onSend,
  onStop,
  answering,
  maxChars,
  inputRef,
}: {
  value: string
  onChange: (value: string) => void
  onSend: () => void
  onStop: () => void
  answering: boolean
  maxChars: number
  /** Lets the page put focus in the box (after a card was answered). */
  inputRef?: RefObject<HTMLTextAreaElement | null>
}) {
  const { t } = useTranslation('assistant')
  const left = maxChars - value.length
  const nearLimit = value.length >= maxChars * 0.9
  const own = useRef<HTMLTextAreaElement>(null)
  const box = inputRef ?? own
  const wasAnswering = useRef(answering)

  // The Send button is replaced by Stop while an answer is written, and focus with it: when the
  // answer ends, the box gets it back unless the person went somewhere else.
  useEffect(() => {
    if (wasAnswering.current && !answering) {
      const active = document.activeElement
      if (!active || active === document.body) box.current?.focus()
    }
    wasAnswering.current = answering
  }, [answering, box])

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault()
      if (!answering && value.trim()) onSend()
    }
  }

  return (
    <form
      className="flex flex-col gap-2"
      onSubmit={(event) => {
        event.preventDefault()
        if (!answering && value.trim()) onSend()
      }}
    >
      <Field label={t('messageLabel')} hint={nearLimit ? t('charsLeft', { count: left }) : undefined}>
        <textarea
          className="min-h-20 w-full rounded-sm border border-control-border bg-surface px-3 py-2 text-base text-ink aria-disabled:cursor-not-allowed aria-disabled:opacity-60"
          value={value}
          maxLength={maxChars}
          rows={3}
          placeholder={t('placeholder')}
          ref={box}
          readOnly={answering}
          aria-disabled={answering}
          onChange={(event) => onChange(event.target.value)}
          onKeyDown={onKeyDown}
        />
      </Field>
      <div>
        {answering ? (
          <Button type="button" onClick={onStop}>
            <Square aria-hidden />
            {t('stop')}
          </Button>
        ) : (
          <Button type="submit" variant="primary" disabled={!value.trim()}>
            <Send aria-hidden />
            {t('send')}
          </Button>
        )}
      </div>
    </form>
  )
}
