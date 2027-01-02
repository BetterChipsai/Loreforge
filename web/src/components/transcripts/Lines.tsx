import { Download, Pencil, Trash2 } from 'lucide-react'
import { type FormEvent, useId, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  MAX_LINE_CHARS,
  type Recording,
  type Transcript,
  type TranscriptLine,
  useEditLine,
} from '@/api/transcripts'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { useErrorMessage } from '@/lib/errors'

import { asText, clock, focusOnOpen, textFileName } from './text'

/** The lines shown at once: a session has thousands, and nobody reads them all in one go. */
export const LINES_AT_ONCE = 300

const keyOf = (line: TranscriptLine) => `${line.recordingId}:${line.seq}`

/** What was said, by all players in the order it was said: to read, search, play and correct. */
export function Lines({
  transcript,
  onPlay,
}: {
  transcript: Transcript
  onPlay: (recording: Recording, fromMs: number) => void
}) {
  const { t } = useTranslation('transcripts')
  const titleId = useId()
  const whoId = useId()
  const [search, setSearch] = useState('')
  const [who, setWho] = useState('')
  const [shown, setShown] = useState(LINES_AT_ONCE)
  const [editing, setEditing] = useState<string | null>(null)
  const { lines, recordings, status } = transcript
  const byId = useMemo(() => new Map(recordings.map((recording) => [recording.id, recording])), [recordings])
  const found = useMemo(() => {
    const wanted = search.trim().toLocaleLowerCase()
    return lines.filter(
      (line) =>
        (who === '' || line.recordingId === who) &&
        (wanted === '' || line.text.toLocaleLowerCase().includes(wanted)),
    )
  }, [lines, search, who])

  const save = () => {
    const url = URL.createObjectURL(new Blob([asText(transcript)], { type: 'text/plain;charset=utf-8' }))
    const link = document.createElement('a')
    link.href = url
    link.download = textFileName(transcript.title)
    link.click()
    URL.revokeObjectURL(url)
  }
  if (recordings.length === 0) return null
  return (
    <section aria-labelledby={titleId} className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id={titleId} className="font-serif text-xl font-semibold">
          {t('lines.title')}
        </h2>
        {lines.length > 0 ? (
          <Button size="sm" onClick={save}>
            <Download aria-hidden />
            {t('lines.download')}
          </Button>
        ) : null}
      </div>
      {lines.length === 0 ? (
        <p className="text-muted">{status === 'done' ? t('lines.silent') : t('lines.none')}</p>
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-3">
            <Input
              type="search"
              className="w-full sm:w-72"
              aria-label={t('lines.search')}
              placeholder={t('lines.search')}
              value={search}
              onChange={(event) => {
                setSearch(event.target.value)
                setShown(LINES_AT_ONCE)
              }}
            />
            {recordings.length > 1 ? (
              <span className="flex items-center gap-2">
                <label htmlFor={whoId} className="text-sm font-medium text-muted">
                  {t('lines.who')}
                </label>
                <select
                  id={whoId}
                  className="h-10 max-w-56 rounded-sm border border-control-border bg-surface px-2 text-sm"
                  value={who}
                  onChange={(event) => {
                    setWho(event.target.value)
                    setShown(LINES_AT_ONCE)
                  }}
                >
                  <option value="">{t('lines.everyone')}</option>
                  {recordings.map((recording) => (
                    <option key={recording.id} value={recording.id}>
                      {recording.speaker}
                    </option>
                  ))}
                </select>
              </span>
            ) : null}
            <span role="status" className="text-sm text-muted">
              {found.length === 0 ? t('lines.noMatch') : t('lines.count', { count: found.length })}
            </span>
          </div>
          <ol className="flex max-w-[80ch] flex-col">
            {found.slice(0, shown).map((line, index) => {
              const recording = byId.get(line.recordingId)
              if (!recording) return null
              const key = keyOf(line)
              return editing === key ? (
                <li key={key} className="py-2">
                  <LineForm
                    transcriptId={transcript.id}
                    line={line}
                    speaker={recording.speaker}
                    onClose={() => setEditing(null)}
                  />
                </li>
              ) : (
                <LineRow
                  key={key}
                  line={line}
                  recording={recording}
                  // A name once for everything someone says in a row, as in a play.
                  named={index === 0 || found[index - 1]?.recordingId !== line.recordingId}
                  onPlay={onPlay}
                  onEdit={() => setEditing(key)}
                />
              )
            })}
          </ol>
          {found.length > shown ? (
            <div>
              <Button onClick={() => setShown(shown + LINES_AT_ONCE)}>{t('lines.more')}</Button>
            </div>
          ) : null}
        </>
      )}
    </section>
  )
}

function LineRow({
  line,
  recording,
  named,
  onPlay,
  onEdit,
}: {
  line: TranscriptLine
  recording: Recording
  named: boolean
  onPlay: (recording: Recording, fromMs: number) => void
  onEdit: () => void
}) {
  const { t } = useTranslation('transcripts')
  const { speaker, hasAudio } = recording
  const time = clock(line.startMs)
  return (
    <li className="group flex items-start gap-3 py-0.5">
      {hasAudio ? (
        <button
          type="button"
          className="mt-1 shrink-0 rounded-sm font-mono text-xs text-muted hover:text-verdigris hover:underline"
          aria-label={t('lines.playFrom', { speaker, time })}
          onClick={() => onPlay(recording, line.startMs)}
        >
          {time}
        </button>
      ) : (
        <span className="mt-1 shrink-0 font-mono text-xs text-muted">{time}</span>
      )}
      <p className="min-w-0 flex-1 break-words">
        <span className={named ? 'block text-sm font-medium' : 'sr-only'}>
          <bdi>{speaker}</bdi>{' '}
        </span>
        <span className="font-serif text-read">{line.text}</span>
        {line.edited ? <span className="ml-2 text-xs text-muted">{t('lines.edited')}</span> : null}
      </p>
      <Button
        variant="ghost"
        size="icon"
        className="size-8 text-muted"
        onClick={onEdit}
        aria-label={t('lines.edit', { speaker })}
      >
        <Pencil aria-hidden />
      </Button>
    </li>
  )
}

function LineForm({
  transcriptId,
  line,
  speaker,
  onClose,
}: {
  transcriptId: string
  line: TranscriptLine
  speaker: string
  onClose: () => void
}) {
  const { t } = useTranslation('transcripts')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const edit = useEditLine(scope, transcriptId)
  const [text, setText] = useState(line.text)
  const submit = (event: FormEvent) => {
    event.preventDefault()
    const corrected = text.trim()
    if (corrected === '' || corrected === line.text) onClose()
    else edit.mutate({ line, text: corrected }, { onSuccess: onClose })
  }
  return (
    <form onSubmit={submit} className="flex flex-col gap-2">
      <textarea
        aria-label={t('lines.text', { speaker })}
        className="min-h-20 w-full rounded-sm border border-control-border bg-surface px-3 py-2 font-serif text-read"
        value={text}
        maxLength={MAX_LINE_CHARS}
        ref={focusOnOpen}
        onChange={(event) => setText(event.target.value)}
      />
      <div className="flex flex-wrap gap-2">
        <Button type="submit" size="sm" variant="primary" disabled={edit.isPending || text.trim() === ''}>
          {t('lines.save')}
        </Button>
        <Button size="sm" variant="ghost" onClick={onClose}>
          {t('lines.cancel')}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={edit.isPending}
          onClick={() => edit.mutate({ line, text: null }, { onSuccess: onClose })}
        >
          <Trash2 aria-hidden />
          {t('lines.delete')}
        </Button>
      </div>
      {edit.error ? <Alert tone="error">{toMessage(edit.error).message}</Alert> : null}
    </form>
  )
}
