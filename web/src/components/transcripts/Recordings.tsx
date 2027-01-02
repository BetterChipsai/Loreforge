import { Pencil, Play, RotateCcw, Trash2 } from 'lucide-react'
import { type FormEvent, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  MAX_SPEAKER_CHARS,
  type Recording,
  type Transcript,
  useDeleteRecording,
  useRenameSpeaker,
  useTranscribeAgain,
} from '@/api/transcripts'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { useErrorMessage } from '@/lib/errors'

import { clock, focusOnOpen } from './text'

/** A transcript's recordings: who speaks in each, how far it is, and what can be done with it. */
export function Recordings({
  transcript,
  onPlay,
}: {
  transcript: Transcript
  onPlay: (recording: Recording, fromMs: number) => void
}) {
  const { t } = useTranslation('transcripts')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const titleId = useId()
  const again = useTranscribeAgain(scope, transcript.id)
  const remove = useDeleteRecording(scope, transcript.id)
  const [asking, setAsking] = useState<{ what: 'again' | 'remove'; recording: Recording } | null>(null)
  const { recordings } = transcript
  const working = transcript.status === 'working'

  const close = () => {
    setAsking(null)
    again.reset()
    remove.reset()
  }
  const transcribe = (recording: Recording) => {
    // Without text there is nothing to lose, so there is nothing to ask.
    if (recording.status !== 'done') again.mutate(recording.id)
    else setAsking({ what: 'again', recording })
  }
  return (
    <section aria-labelledby={titleId} className="flex flex-col gap-3">
      <h2 id={titleId} className="font-serif text-xl font-semibold">
        {t('recordings.title')}
      </h2>
      {recordings.length === 0 ? (
        <p className="text-muted">{t('recordings.none')}</p>
      ) : (
        <ul className="flex flex-col divide-y divide-line border-y border-line">
          {recordings.map((recording) => (
            <Row
              key={recording.id}
              transcript={transcript}
              recording={recording}
              busy={again.isPending}
              onPlay={() => onPlay(recording, 0)}
              onAgain={() => transcribe(recording)}
              onRemove={() => setAsking({ what: 'remove', recording })}
            />
          ))}
        </ul>
      )}
      {again.error && asking === null ? <Alert tone="error">{toMessage(again.error).message}</Alert> : null}
      {working ? <p className="text-sm text-muted">{t('recordings.leaveHint')}</p> : null}
      <ConfirmDialog
        open={asking?.what === 'again'}
        onOpenChange={(open) => (open ? undefined : close())}
        title={t('recordings.againTitle', { speaker: asking?.recording.speaker ?? '' })}
        description={t('recordings.againBody')}
        confirmLabel={t('recordings.again')}
        pending={again.isPending}
        error={again.error ? toMessage(again.error).message : undefined}
        onConfirm={() => asking && again.mutate(asking.recording.id, { onSuccess: close })}
      />
      <ConfirmDialog
        open={asking?.what === 'remove'}
        onOpenChange={(open) => (open ? undefined : close())}
        title={t('recordings.removeTitle', { speaker: asking?.recording.speaker ?? '' })}
        description={t('recordings.removeBody')}
        confirmLabel={t('recordings.removeConfirm')}
        pending={remove.isPending}
        error={remove.error ? toMessage(remove.error).message : undefined}
        onConfirm={() => asking && remove.mutate(asking.recording.id, { onSuccess: close })}
      />
    </section>
  )
}

function Row({
  transcript,
  recording,
  busy,
  onPlay,
  onAgain,
  onRemove,
}: {
  transcript: Transcript
  recording: Recording
  busy: boolean
  onPlay: () => void
  onAgain: () => void
  onRemove: () => void
}) {
  const { t } = useTranslation('transcripts')
  const [renaming, setRenaming] = useState(false)
  const { speaker, fileName, durationMs, hasAudio, status } = recording
  const ended = status === 'done' || status === 'failed'
  return (
    <li className="flex flex-col gap-2 py-3">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        {renaming ? (
          <SpeakerForm
            transcriptId={transcript.id}
            recording={recording}
            onClose={() => setRenaming(false)}
          />
        ) : (
          <div className="flex min-w-0 grow basis-full flex-wrap items-center gap-x-2 sm:basis-0">
            <span className="font-medium break-words">
              <bdi>{speaker}</bdi>
            </span>
            <Button
              variant="ghost"
              size="icon"
              className="size-9"
              onClick={() => setRenaming(true)}
              aria-label={t('recordings.rename', { speaker })}
            >
              <Pencil aria-hidden />
            </Button>
            <span className="min-w-0 text-sm break-words text-muted">
              <bdi>{fileName}</bdi>
              {durationMs ? ` · ${clock(durationMs)}` : null}
            </span>
          </div>
        )}
        <div className="flex flex-wrap items-center gap-2">
          {hasAudio ? (
            <Button size="sm" onClick={onPlay} aria-label={t('recordings.playLabel', { speaker })}>
              <Play aria-hidden />
              {t('recordings.play')}
            </Button>
          ) : null}
          {hasAudio && ended ? (
            <Button
              size="sm"
              disabled={busy}
              onClick={onAgain}
              aria-label={t('recordings.againLabel', { speaker })}
            >
              <RotateCcw aria-hidden />
              {t('recordings.again')}
            </Button>
          ) : null}
          <Button
            variant="ghost"
            size="icon"
            className="size-9"
            onClick={onRemove}
            aria-label={t('recordings.remove', { speaker })}
          >
            <Trash2 aria-hidden />
          </Button>
        </div>
      </div>
      <State recording={recording} kept={transcript.keepAudio} />
    </li>
  )
}

/** How far a recording is, why it failed, and when its sound goes. */
function State({ recording, kept }: { recording: Recording; kept: boolean }) {
  const { t, i18n } = useTranslation('transcripts')
  const { status, problem, positionMs, durationMs, hasAudio, audioUntil } = recording
  if (status === 'queued') return <p className="text-sm text-muted">{t('recordings.state.queued')}</p>
  if (status === 'running')
    return (
      <label className="flex flex-col gap-1 text-sm text-muted">
        {durationMs
          ? t('recordings.state.running', { position: clock(positionMs), duration: clock(durationMs) })
          : t('recordings.state.runningUnknown', { position: clock(positionMs) })}
        <progress
          className="h-2 w-full max-w-md"
          {...(durationMs ? { value: Math.min(positionMs, durationMs), max: durationMs } : {})}
        />
      </label>
    )
  const date = new Intl.DateTimeFormat(i18n.resolvedLanguage ?? 'en', { dateStyle: 'medium' })
  return (
    <>
      {status === 'failed' ? (
        <Alert tone="warning">{t(`recordings.problem.${problem ?? 'internal'}`)}</Alert>
      ) : null}
      {problem === 'gone' ? null : (
        <p className="text-sm text-muted">
          {!hasAudio
            ? t('recordings.state.gone')
            : kept || audioUntil == null
              ? t('recordings.state.kept')
              : t('recordings.state.until', { date: date.format(new Date(audioUntil)) })}
        </p>
      )}
    </>
  )
}

function SpeakerForm({
  transcriptId,
  recording,
  onClose,
}: {
  transcriptId: string
  recording: Recording
  onClose: () => void
}) {
  const { t } = useTranslation('transcripts')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const rename = useRenameSpeaker(scope, transcriptId)
  const [speaker, setSpeaker] = useState(recording.speaker)
  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (speaker.trim() === '') return
    rename.mutate({ recordingId: recording.id, speaker: speaker.trim() }, { onSuccess: onClose })
  }
  return (
    <form onSubmit={submit} className="flex min-w-0 grow basis-full flex-wrap items-center gap-2 sm:basis-0">
      <Input
        className="w-full sm:w-56"
        aria-label={t('recordings.speaker')}
        value={speaker}
        maxLength={MAX_SPEAKER_CHARS}
        ref={focusOnOpen}
        autoComplete="off"
        onChange={(event) => setSpeaker(event.target.value)}
      />
      <Button type="submit" size="sm" variant="primary" disabled={rename.isPending || speaker.trim() === ''}>
        {t('recordings.save')}
      </Button>
      <Button size="sm" variant="ghost" onClick={onClose}>
        {t('recordings.cancel')}
      </Button>
      {rename.error ? <Alert tone="error">{toMessage(rename.error).message}</Alert> : null}
    </form>
  )
}
