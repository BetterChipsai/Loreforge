import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Download, Mic, Square, Trash2 } from 'lucide-react'
import { useEffect, useId, useRef, useState } from 'react'
import { Trans, useTranslation } from 'react-i18next'

import {
  type LiveRecording,
  type Recording,
  archiveUrl,
  recordingsQuery,
  trackUrl,
  useDeleteRecording,
  useStopRecording,
} from '@/api/recorder'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { useBytes } from '@/lib/bytes'
import { useDuration } from '@/lib/duration'
import { useErrorMessage } from '@/lib/errors'
import { useDateTime } from '@/lib/format'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

const useTime = () => {
  const format = useDateTime()
  return (ms: number) => format(new Date(ms).toISOString())
}

/** What the Discord recorder recorded (ADR-165): the recording that runs, then the finished ones. */
export function RecordingsPage() {
  const { t } = useTranslation('recorder')
  useDocumentTitle(t('page.title'))
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const formatBytes = useBytes()
  const formatTime = useTime()
  const query = useQuery({ ...recordingsQuery(scope), enabled: scope.isDm })
  const remove = useDeleteRecording()
  const [deleting, setDeleting] = useState<Recording | null>(null)
  const [notice, setNotice] = useState<'deleted' | 'ended' | 'endedEmpty' | null>(null)
  const opener = useRef<HTMLElement | null>(null)
  const heading = useRef<HTMLHeadingElement>(null)
  const data = query.data
  const recordings = data?.recordings ?? []

  // When the recording that ran is over, its part of the page goes, with the button in it.
  const liveId = data?.live?.id
  const [shownLive, setShownLive] = useState(liveId)
  if (data && shownLive !== liveId) {
    setShownLive(liveId)
    const kept = recordings.some(({ id }) => id === shownLive)
    setNotice(shownLive === undefined ? null : kept ? 'ended' : 'endedEmpty')
  }
  useEffect(() => {
    if (shownLive === undefined && document.activeElement === document.body) heading.current?.focus()
  }, [shownLive])

  return (
    <div className="flex max-w-3xl flex-col gap-6">
      <h1
        ref={heading}
        tabIndex={-1}
        className="font-serif text-2xl font-semibold focus:outline-none md:text-3xl"
      >
        {t('page.title')}
      </h1>
      <p className="max-w-[68ch] text-muted">{t('page.intro')}</p>
      {query.error ? <Alert tone="error">{toMessage(query.error).message}</Alert> : null}
      {data && !data.enabled ? (
        <Alert>
          {t('page.off')}{' '}
          <Link to="/admin/modules" className="underline underline-offset-2">
            {t('page.toModules')}
          </Link>
        </Alert>
      ) : null}
      {data?.live ? <Live live={data.live} /> : null}
      {/* Kept in the page, so the change is announced. */}
      <p role="status" className={notice ? 'text-sm' : 'sr-only'}>
        {notice ? t(`page.${notice}`) : ''}
      </p>
      {data && recordings.length === 0 && !data.live ? (
        <p>{data.enabled ? t('page.empty') : t('page.emptyOff')}</p>
      ) : null}
      {recordings.length > 0 ? (
        <>
          <ul className="divide-y divide-line border-y border-line">
            {recordings.map((recording) => (
              <li key={recording.id}>
                <RecordingRow
                  recording={recording}
                  onDelete={(button) => {
                    opener.current = button
                    remove.reset()
                    setNotice(null)
                    setDeleting(recording)
                  }}
                />
              </li>
            ))}
          </ul>
          <p className="max-w-[68ch] text-sm text-muted">{t('page.notInBackups')}</p>
        </>
      ) : null}
      {data?.freeBytes !== undefined && data.freeBytes !== null ? (
        <p className="text-sm text-muted">{t('page.free', { size: formatBytes(data.freeBytes) })}</p>
      ) : null}
      <ConfirmDialog
        open={deleting !== null}
        onOpenChange={(open) => {
          if (!open) setDeleting(null)
        }}
        title={t('recording.deleteTitle')}
        description={t('recording.deleteBody', { time: deleting ? formatTime(deleting.startedAt) : '' })}
        confirmLabel={t('recording.deleteConfirm')}
        pending={remove.isPending}
        error={remove.error ? toMessage(remove.error).message : undefined}
        returnFocusTo={opener}
        onConfirm={() =>
          deleting &&
          remove.mutate(deleting.id, {
            onSuccess: () => {
              // Its button goes with the recording.
              opener.current = heading.current
              setDeleting(null)
              setNotice('deleted')
            },
          })
        }
      />
    </div>
  )
}

function Where({ channel, server }: { channel: string; server: string }) {
  const { t } = useTranslation('recorder')
  return (
    <Trans
      t={t}
      i18nKey="recording.where"
      components={{ channel: <bdi>{channel}</bdi>, server: <bdi>{server}</bdi> }}
    />
  )
}

/** The recording that runs: where, since when, and who has been heard, to see that it works. */
function Live({ live }: { live: LiveRecording }) {
  const { t } = useTranslation('recorder')
  const id = useId()
  const toMessage = useErrorMessage()
  const formatTime = useTime()
  const formatDuration = useDuration()
  const stop = useStopRecording()
  const ending = live.state === 'ending' || stop.isPending
  return (
    <section
      aria-labelledby={id}
      className="flex flex-col gap-3 rounded-md border border-l-4 border-line border-l-wax/50 p-4"
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 id={id} className="flex items-center gap-2 font-serif text-xl font-semibold">
            <Mic className="size-4 shrink-0 text-wax" aria-hidden />
            {t('live.title')}
          </h2>
          <p className="break-words">
            <Where channel={live.channel} server={live.server} />
          </p>
          <p className="text-sm text-muted">
            {t('live.since', { time: formatTime(live.startedAt) })}
            {' · '}
            {t('live.people', { count: live.people })}
          </p>
        </div>
        <Button variant="primary" disabled={ending} onClick={() => stop.mutate()}>
          <Square aria-hidden />
          {ending ? t('live.stopping') : t('live.stop')}
        </Button>
      </div>
      {stop.error ? <Alert tone="error">{toMessage(stop.error).message}</Alert> : null}
      {live.state === 'recording' ? null : (
        <p role="status" className="text-sm">
          {t(`live.${live.state}`)}
        </p>
      )}
      {live.speakers.length === 0 ? (
        <p className="text-sm text-muted">{t('live.nobody')}</p>
      ) : (
        <ul className="flex flex-col gap-1 text-sm">
          {live.speakers.map((speaker) => (
            <li key={speaker.id}>
              <bdi className="font-medium">{speaker.name}</bdi>{' '}
              <span className="text-muted">
                {t('live.spoken', { duration: formatDuration(speaker.spokenMs) })}
              </span>
            </li>
          ))}
        </ul>
      )}
    </section>
  )
}

/** "2027-01-01 20-15": sorts by time, and every system can store it in a file name. */
function fileDate(ms: number): string {
  const date = new Date(ms)
  const two = (value: number) => String(value).padStart(2, '0')
  const day = [date.getFullYear(), two(date.getMonth() + 1), two(date.getDate())].join('-')
  return `${day} ${two(date.getHours())}-${two(date.getMinutes())}`
}

function RecordingRow({
  recording,
  onDelete,
}: {
  recording: Recording
  onDelete: (button: HTMLElement) => void
}) {
  const { t } = useTranslation('recorder')
  const formatTime = useTime()
  const formatBytes = useBytes()
  const formatDuration = useDuration()
  const [open, setOpen] = useState(false)
  const files = useId()
  const time = formatTime(recording.startedAt)
  const fileName = t('recording.fileName', { date: fileDate(recording.startedAt) })
  const early = recording.ended !== 'stopped' && recording.ended !== 'empty' ? recording.ended : null

  return (
    <div className="flex flex-col gap-3 py-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 className="font-serif text-lg font-semibold">{time}</h2>
          <p className="break-words">
            <Where channel={recording.channel} server={recording.server} />
          </p>
          <p className="text-sm text-muted">
            {formatDuration(recording.durationMs)}
            {' · '}
            {t('recording.people', { count: recording.tracks.length })}
            {' · '}
            {formatBytes(recording.sizeBytes)}
            {' · '}
            {t('recording.startedBy')} <bdi>{recording.startedBy}</bdi>
          </p>
          {early ? <p className="text-sm">{t(`recording.ended.${early}`)}</p> : null}
        </div>
        <div className="flex flex-wrap gap-2">
          <Button
            size="sm"
            aria-expanded={open}
            aria-controls={open ? files : undefined}
            aria-label={open ? t('recording.hideLabel', { time }) : t('recording.showLabel', { time })}
            onClick={() => setOpen((now) => !now)}
          >
            {open ? t('recording.hide') : t('recording.show')}
          </Button>
          <Button asChild size="sm">
            <a
              href={archiveUrl(recording.id)}
              download={`${fileName}.zip`}
              aria-label={t('recording.downloadLabel', { time })}
            >
              <Download aria-hidden />
              {t('recording.download')}
            </a>
          </Button>
          <Button
            size="sm"
            aria-label={t('recording.deleteLabel', { time })}
            onClick={(event) => onDelete(event.currentTarget)}
          >
            <Trash2 aria-hidden />
            {t('recording.delete')}
          </Button>
        </div>
      </div>
      {open ? (
        <div id={files} className="flex flex-col gap-3">
          <ul className="flex flex-col gap-3">
            {recording.tracks.map((track) => (
              <li key={track.id} className="flex flex-col gap-1">
                <p className="text-sm">
                  <bdi className="font-medium">{track.name}</bdi>{' '}
                  <span className="text-muted">
                    {t('live.spoken', { duration: formatDuration(track.spokenMs) })}
                  </span>
                </p>
                <div className="flex items-center gap-2">
                  {/* eslint-disable-next-line jsx-a11y/media-has-caption -- a recorded voice has no captions */}
                  <audio
                    controls
                    preload="none"
                    src={trackUrl(recording.id, track.id)}
                    aria-label={t('recording.play', { name: track.name })}
                    className="h-10 min-w-0 flex-1"
                  />
                  <Button asChild variant="ghost" size="icon">
                    <a
                      href={trackUrl(recording.id, track.id)}
                      download={`${fileName} ${track.name}.ogg`}
                      aria-label={t('recording.downloadTrack', { name: track.name })}
                    >
                      <Download aria-hidden />
                    </a>
                  </Button>
                </div>
              </li>
            ))}
          </ul>
          <p className="max-w-[68ch] text-sm text-muted">{t('recording.playHint')}</p>
        </div>
      ) : null}
    </div>
  )
}
