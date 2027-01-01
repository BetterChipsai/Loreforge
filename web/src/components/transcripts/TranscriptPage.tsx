import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { ArrowLeft, Pencil, Trash2 } from 'lucide-react'
import { useCallback, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { ApiRequestError } from '@/api/client'
import {
  MAX_RECORDINGS,
  type Recording,
  type Transcript,
  transcriptQuery,
  transcriptsQuery,
  useDeleteTranscript,
  useUpdateTranscript,
} from '@/api/transcripts'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog, Dialog, DialogContent } from '@/components/ui/dialog'
import { useErrorMessage } from '@/lib/errors'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

import { AddRecordings } from './AddRecordings'
import { Lines } from './Lines'
import { ModuleNotice } from './ModuleNotice'
import { Player, type PlayRequest } from './Player'
import { Recordings } from './Recordings'
import { TranscriptForm } from './TranscriptForm'

/** One transcript: its recordings, and what was said in them. */
export function TranscriptPage({ id, onDeleted }: { id: string; onDeleted: () => void }) {
  const { t } = useTranslation('transcripts')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const transcript = useQuery(transcriptQuery(scope, id))
  const missing = transcript.error instanceof ApiRequestError && [400, 404].includes(transcript.error.status)
  return (
    <div className="flex max-w-4xl flex-col gap-6">
      <Link
        to="/transcripts"
        className="inline-flex items-center gap-1.5 self-start text-sm text-muted hover:text-verdigris"
      >
        <ArrowLeft className="size-4" aria-hidden />
        {t('back')}
      </Link>
      {transcript.isPending ? <p className="text-muted">{t('loading')}</p> : null}
      {transcript.isError ? (
        <Alert tone="error">{missing ? t('notFound') : toMessage(transcript.error).message}</Alert>
      ) : null}
      {transcript.data ? <Loaded transcript={transcript.data} onDeleted={onDeleted} /> : null}
    </div>
  )
}

function Loaded({ transcript, onDeleted }: { transcript: Transcript; onDeleted: () => void }) {
  const { t } = useTranslation('transcripts')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  useDocumentTitle(transcript.title)
  const module = useQuery(transcriptsQuery(scope)).data?.module
  const update = useUpdateTranscript(scope, transcript.id)
  const remove = useDeleteTranscript(scope)
  const [editing, setEditing] = useState(false)
  const [deleting, setDeleting] = useState(false)
  const [play, setPlay] = useState<PlayRequest | null>(null)
  const onPlay = useCallback(
    (recording: Recording, fromMs: number) =>
      setPlay((last) => ({ recording, fromMs, request: (last?.request ?? 0) + 1 })),
    [],
  )
  // A recording that was deleted meanwhile stops, and a new name shows at once.
  const playing =
    play && transcript.recordings.find(({ id, hasAudio }) => id === play.recording.id && hasAudio)
  const { page, recordings } = transcript

  return (
    <>
      <header className="flex flex-col gap-3">
        <h1 className="font-serif text-2xl font-semibold break-words md:text-3xl">{transcript.title}</h1>
        <p className="flex flex-wrap gap-x-4 gap-y-1 text-sm text-muted">
          {page ? (
            <span>
              {t('one.sessionLog')}{' '}
              <Link to="/p/$pageId/{-$slug}" params={{ pageId: page.id }} className="text-ink underline">
                {page.title}
              </Link>
            </span>
          ) : null}
          <span>
            {t('one.language')} {t(`form.languages.${transcript.language}`)}
          </span>
        </p>
        <div className="flex flex-wrap gap-2">
          <Button
            size="sm"
            onClick={() => {
              update.reset()
              setEditing(true)
            }}
          >
            <Pencil aria-hidden />
            {t('one.edit')}
          </Button>
          <Button
            size="sm"
            onClick={() => {
              remove.reset()
              setDeleting(true)
            }}
          >
            <Trash2 aria-hidden />
            {t('one.delete')}
          </Button>
        </div>
      </header>

      {module ? <ModuleNotice module={module} /> : null}
      <Recordings transcript={transcript} onPlay={onPlay} />
      {module?.state === 'ready' && recordings.length < MAX_RECORDINGS ? (
        <AddRecordings
          key={transcript.id}
          transcriptId={transcript.id}
          present={recordings.length}
          maxBytes={module.maxUploadBytes}
        />
      ) : null}
      <Lines key={`lines-${transcript.id}`} transcript={transcript} onPlay={onPlay} />
      {play && playing ? (
        <Player transcriptId={transcript.id} play={{ ...play, recording: playing }} />
      ) : null}

      <Dialog open={editing} onOpenChange={setEditing}>
        <DialogContent title={t('one.editTitle')} description={t('one.editBody')}>
          <TranscriptForm
            transcript={transcript}
            onSubmit={(settings) => update.mutate(settings, { onSuccess: () => setEditing(false) })}
            onCancel={() => setEditing(false)}
            pending={update.isPending}
            error={update.error}
          />
        </DialogContent>
      </Dialog>
      <ConfirmDialog
        open={deleting}
        onOpenChange={setDeleting}
        title={t('one.deleteTitle', { title: transcript.title })}
        description={t('one.deleteBody')}
        confirmLabel={t('one.deleteConfirm')}
        pending={remove.isPending}
        error={remove.error ? toMessage(remove.error).message : undefined}
        onConfirm={() => remove.mutate(transcript.id, { onSuccess: onDeleted })}
      />
    </>
  )
}
