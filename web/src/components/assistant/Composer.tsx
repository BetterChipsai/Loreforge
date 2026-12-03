import { Send, Square } from 'lucide-react'
import type { KeyboardEvent } from 'react'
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
}: {
  value: string
  onChange: (value: string) => void
  onSend: () => void
  onStop: () => void
  answering: boolean
  maxChars: number
}) {
  const { t } = useTranslation('assistant')
  const left = maxChars - value.length
  const nearLimit = value.length >= maxChars * 0.9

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
          className="min-h-20 w-full rounded-sm border border-control-border bg-surface px-3 py-2 text-base text-ink disabled:cursor-not-allowed disabled:opacity-60"
          value={value}
          maxLength={maxChars}
          rows={3}
          placeholder={t('placeholder')}
          disabled={answering}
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
