import { CirclePlus, FileAudio, Square, X } from 'lucide-react'
import { useId, useRef } from 'react'
import { useTranslation } from 'react-i18next'

import { MAX_RECORDINGS, MAX_SPEAKER_CHARS } from '@/api/transcripts'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { useBytes } from '@/lib/bytes'
import { useErrorMessage } from '@/lib/errors'

import { type ChosenFile, useRecordingUploads } from './useRecordingUploads'

/** What the browser's file dialog offers. The server looks at the bytes, not at the name. */
const ACCEPT = 'audio/*,.mp3,.wav,.flac,.aac,.ogg,.oga,.opus,.m4a,.mp4,.webm'

/** Adds the recordings of a session: choose the files, say who speaks in each, and send them. */
export function AddRecordings({
  transcriptId,
  present,
  maxBytes,
}: {
  transcriptId: string
  /** How many recordings the transcript has already. */
  present: number
  maxBytes: number
}) {
  const { t } = useTranslation('transcripts')
  const bytes = useBytes()
  const titleId = useId()
  const input = useRef<HTMLInputElement>(null)
  const { files, busy, choose, rename, leaveOut, start, stop } = useRecordingUploads(transcriptId)

  const tooMany = present + files.length > MAX_RECORDINGS
  const problemOf = ({ file, speaker }: ChosenFile): string | undefined => {
    if (file.size === 0) return t('add.empty')
    if (file.size > maxBytes) return t('add.tooLarge', { size: bytes(maxBytes) })
    return speaker.trim() === '' ? t('add.noName') : undefined
  }
  const open = files.filter((item) => item.state !== 'sending' && item.state !== 'waiting')
  const ready = open.length > 0 && !tooMany && files.every((item) => problemOf(item) === undefined)
  const again = open.length > 0 && open.every((item) => item.state !== 'chosen')

  return (
    <section aria-labelledby={titleId} className="flex flex-col gap-3 rounded-sm border border-line p-3">
      <h3 id={titleId} className="font-medium">
        {t('add.title')}
      </h3>
      <p className="max-w-[68ch] text-sm text-muted">
        {t('add.hint')} {t('add.consent')}
      </p>
      <div>
        <input
          ref={input}
          type="file"
          multiple
          accept={ACCEPT}
          aria-label={t('add.choose')}
          className="hidden"
          tabIndex={-1}
          onChange={(event) => {
            choose([...(event.target.files ?? [])])
            // The same file can be chosen again after it was left out.
            event.target.value = ''
          }}
        />
        <Button onClick={() => input.current?.click()} disabled={present + files.length >= MAX_RECORDINGS}>
          <FileAudio aria-hidden />
          {t('add.choose')}
        </Button>
      </div>
      {files.length > 0 ? (
        <ul className="flex flex-col divide-y divide-line border-y border-line">
          {files.map((item) => (
            <ChosenRow
              key={item.key}
              item={item}
              problem={problemOf(item)}
              onRename={(speaker) => rename(item.key, speaker)}
              onLeaveOut={() => leaveOut(item.key)}
              onStop={() => stop(item.key)}
            />
          ))}
        </ul>
      ) : null}
      {tooMany ? <Alert tone="error">{t('add.full', { max: MAX_RECORDINGS })}</Alert> : null}
      {busy ? <p className="text-sm font-medium">{t('add.stay')}</p> : null}
      {open.length > 0 ? (
        <div>
          <Button variant="primary" onClick={start} disabled={!ready}>
            <CirclePlus aria-hidden />
            {again ? t('add.retry') : t('add.start', { count: open.length })}
          </Button>
        </div>
      ) : null}
    </section>
  )
}

function ChosenRow({
  item,
  problem,
  onRename,
  onLeaveOut,
  onStop,
}: {
  item: ChosenFile
  problem: string | undefined
  onRename: (speaker: string) => void
  onLeaveOut: () => void
  onStop: () => void
}) {
  const { t } = useTranslation('transcripts')
  const toMessage = useErrorMessage()
  const bytes = useBytes()
  const problemId = useId()
  const { file, speaker, state, sent } = item
  const moving = state === 'waiting' || state === 'sending'
  const message = problem ?? (state === 'failed' ? toMessage(item.error).message : undefined)
  return (
    <li className="flex flex-col gap-2 py-3">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <Input
          className="w-full sm:w-56"
          aria-label={t('add.who', { file: file.name })}
          aria-invalid={problem ? true : undefined}
          aria-describedby={message ? problemId : undefined}
          value={speaker}
          maxLength={MAX_SPEAKER_CHARS}
          disabled={moving}
          autoComplete="off"
          onChange={(event) => onRename(event.target.value)}
        />
        <span className="min-w-0 flex-1 text-sm break-words text-muted">
          <bdi>{file.name}</bdi> · {bytes(file.size)}
        </span>
        {moving ? (
          <Button size="sm" onClick={onStop} aria-label={t('add.stopLabel', { file: file.name })}>
            <Square aria-hidden />
            {t('add.stop')}
          </Button>
        ) : (
          <Button
            variant="ghost"
            size="icon"
            className="size-9"
            onClick={onLeaveOut}
            aria-label={t('add.remove', { file: file.name })}
          >
            <X aria-hidden />
          </Button>
        )}
      </div>
      {state === 'sending' ? (
        <label className="flex flex-col gap-1 text-sm text-muted">
          {t('add.sending', { sent: bytes(sent), size: bytes(file.size) })}
          <progress className="h-2 w-full max-w-md" value={sent} max={file.size} />
        </label>
      ) : null}
      {state === 'waiting' ? <p className="text-sm text-muted">{t('add.waiting')}</p> : null}
      {state === 'stopped' ? <p className="text-sm text-muted">{t('add.stopped')}</p> : null}
      {message ? (
        <p id={problemId} className="text-sm text-wax" role={state === 'failed' ? 'alert' : undefined}>
          {message}
        </p>
      ) : null}
    </li>
  )
}
