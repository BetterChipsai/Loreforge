import { useQuery } from '@tanstack/react-query'
import { type FormEvent, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { universesQuery } from '@/api/content'
import { pageListQuery } from '@/api/relations'
import { MAX_TITLE_CHARS, type SpokenLanguage, type TranscriptSummary } from '@/api/transcripts'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { currentLanguage } from '@/i18n'
import { useCurrentUniverse } from '@/lib/currentUniverse'
import { useErrorMessage } from '@/lib/errors'

export interface TranscriptSettings {
  title: string
  pageId: string | null
  language: SpokenLanguage
  keepAudio: boolean
}

const LANGUAGES: readonly SpokenLanguage[] = ['de', 'en']

/** The session logs of the current universe, and the one a transcript already belongs to. */
function useSessionLogs(current: { id: string; title: string } | null | undefined) {
  const scope = useViewerScope()
  const remembered = useCurrentUniverse()
  const universes = useQuery(universesQuery(scope)).data ?? []
  const universe = universes.find((item) => item.id === remembered) ?? universes[0]
  const logs = useQuery({
    ...pageListQuery(scope, universe?.id ?? '', { kind: 'sessionLog' }),
    enabled: Boolean(universe),
  })
  const list = (logs.data ?? []).map(({ id, title }) => ({ id, title }))
  return current && !list.some((log) => log.id === current.id) ? [current, ...list] : list
}

/** A new transcript (without `transcript`), or the settings of one. */
export function TranscriptForm({
  transcript,
  page,
  onSubmit,
  onCancel,
  pending,
  error,
}: {
  transcript?: TranscriptSummary
  /** The session log a new transcript was started from. */
  page?: string | undefined
  onSubmit: (settings: TranscriptSettings) => void
  onCancel: () => void
  pending: boolean
  error: unknown
}) {
  const { t } = useTranslation('transcripts')
  const toMessage = useErrorMessage()
  const languageName = useId()
  const logs = useSessionLogs(transcript?.page)
  const [typed, setTitle] = useState(transcript?.title ?? null)
  const [chosen, setPage] = useState(transcript ? (transcript.page?.id ?? '') : (page ?? ''))
  const [language, setLanguage] = useState<SpokenLanguage>(transcript?.language ?? currentLanguage())
  const [keepAudio, setKeepAudio] = useState(transcript?.keepAudio ?? false)
  const log = logs.find((item) => item.id === chosen)
  // A transcript of a session log is called like it, until the DM types something else.
  const title = typed ?? log?.title ?? ''
  const problem = error ? toMessage(error) : undefined

  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (title.trim() === '' || pending) return
    onSubmit({ title: title.trim(), pageId: log?.id ?? null, language, keepAudio })
  }
  return (
    <form onSubmit={submit} className="flex flex-col gap-4">
      <Field
        label={t('form.name')}
        hint={t('form.nameHint')}
        error={problem?.field === 'title' ? problem.message : undefined}
      >
        <Input
          value={title}
          maxLength={MAX_TITLE_CHARS}
          required
          autoComplete="off"
          onChange={(event) => setTitle(event.target.value)}
        />
      </Field>
      <Field label={t('form.page')} error={problem?.field === 'pageId' ? problem.message : undefined}>
        <select
          className="h-10 w-full rounded-sm border border-control-border bg-surface px-2 text-base"
          value={log?.id ?? ''}
          onChange={(event) => setPage(event.target.value)}
        >
          <option value="">{t('form.noPage')}</option>
          {logs.map((item) => (
            <option key={item.id} value={item.id}>
              {item.title}
            </option>
          ))}
        </select>
      </Field>
      <fieldset className="flex flex-col gap-1">
        <legend className="mb-1 text-sm font-medium">{t('form.language')}</legend>
        {LANGUAGES.map((value) => (
          <label key={value} className="flex items-center gap-2 text-sm">
            <input
              type="radio"
              name={languageName}
              value={value}
              checked={language === value}
              onChange={() => setLanguage(value)}
            />
            {t(`form.languages.${value}`)}
          </label>
        ))}
        {transcript ? <p className="text-sm text-muted">{t('form.languageHint')}</p> : null}
      </fieldset>
      {transcript ? (
        <label className="flex items-start gap-2 text-sm">
          <input
            type="checkbox"
            className="mt-1"
            checked={keepAudio}
            onChange={(event) => setKeepAudio(event.target.checked)}
          />
          <span>
            {t('form.keepAudio')}
            <span className="block text-muted">{t('form.keepAudioHint')}</span>
          </span>
        </label>
      ) : null}
      {problem && problem.field !== 'title' && problem.field !== 'pageId' ? (
        <Alert tone="error">{problem.message}</Alert>
      ) : null}
      <div className="flex justify-end gap-2">
        <Button variant="secondary" onClick={onCancel}>
          {t('form.cancel')}
        </Button>
        <Button type="submit" variant="primary" disabled={pending || title.trim() === ''}>
          {transcript ? t('form.save') : t('form.create')}
        </Button>
      </div>
    </form>
  )
}
