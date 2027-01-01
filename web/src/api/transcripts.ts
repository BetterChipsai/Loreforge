import { queryOptions, useMutation, useQueryClient } from '@tanstack/react-query'

import { ApiRequestError, fetchClient, isEnvelope, unwrap } from './client'
import type { components } from './schema.gen'
import type { ViewerScope } from './viewer'

/** Transcripts of sessions (ADR-164): what each player said, heard by the speech-to-text module. */
export type Transcripts = components['schemas']['TranscriptsView']
export type Transcript = components['schemas']['TranscriptView']
export type TranscriptSummary = components['schemas']['TranscriptSummaryView']
export type Recording = components['schemas']['TranscriptRecordingView']
export type TranscriptLine = components['schemas']['TranscriptLineView']
export type SpokenLanguage = components['schemas']['SpokenLanguage']
export type CreateTranscriptRequest = components['schemas']['CreateTranscriptRequest']
export type UpdateTranscriptRequest = components['schemas']['UpdateTranscriptRequest']

/** The module's key, as the module manager and Admin → Modules know it. */
export const SPEECH_MODULE = 'speech-to-text'
/** The most recordings of one transcript, and the longest names and lines (`domain::transcripts`). */
export const MAX_RECORDINGS = 16
export const MAX_SPEAKER_CHARS = 80
export const MAX_TITLE_CHARS = 200
export const MAX_LINE_CHARS = 2000

type Scoped = Pick<ViewerScope, 'key' | 'headers'>

/** DM only, in the DM's own view. Keyed like all content, so a renamed or deleted page shows here too. */
export const transcriptKeys = {
  all: (scope: Pick<ViewerScope, 'key'>) => ['v', scope.key, 'transcripts'] as const,
  list: (scope: Pick<ViewerScope, 'key'>) => [...transcriptKeys.all(scope), 'list'] as const,
  one: (scope: Pick<ViewerScope, 'key'>, id: string) => [...transcriptKeys.all(scope), 'one', id] as const,
}

/** How often something that is being transcribed is read again: an hour takes the model minutes. */
export const TRANSCRIPTS_POLL_MS = 5000

/** Whether recordings can be added now, and every transcript. */
export function transcriptsQuery(scope: Scoped) {
  return queryOptions({
    queryKey: transcriptKeys.list(scope),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/transcripts', { headers: scope.headers })),
    refetchInterval: (query) =>
      query.state.data?.transcripts.some((item) => item.status === 'working') ? TRANSCRIPTS_POLL_MS : false,
  })
}

/** One transcript with what was said so far. */
export function transcriptQuery(scope: Scoped, id: string) {
  return queryOptions({
    queryKey: transcriptKeys.one(scope, id),
    queryFn: () =>
      unwrap(
        fetchClient.GET('/api/v1/transcripts/{id}', { params: { path: { id } }, headers: scope.headers }),
      ),
    retry: false,
    refetchInterval: (query) => (query.state.data?.status === 'working' ? TRANSCRIPTS_POLL_MS : false),
  })
}

/** A write's reply goes to the view it was sent from, whatever the view is when it arrives. */
const sentFrom = (scope: Scoped) => () => ({ sentAs: { key: scope.key } })

function useStored() {
  const queryClient = useQueryClient()
  return (sentAs: Pick<ViewerScope, 'key'>, transcript: Transcript) => {
    queryClient.setQueryData(transcriptKeys.one(sentAs, transcript.id), transcript)
    void queryClient.invalidateQueries({ queryKey: transcriptKeys.list(sentAs) })
  }
}

export function useCreateTranscript(scope: Scoped) {
  const stored = useStored()
  return useMutation({
    mutationFn: (body: CreateTranscriptRequest) =>
      unwrap(fetchClient.POST('/api/v1/transcripts', { body, headers: scope.headers })),
    onMutate: sentFrom(scope),
    onSuccess: (transcript, _body, context) => stored(context.sentAs, transcript),
  })
}

export function useUpdateTranscript(scope: Scoped, id: string) {
  const stored = useStored()
  return useMutation({
    mutationFn: (body: UpdateTranscriptRequest) =>
      unwrap(
        fetchClient.PUT('/api/v1/transcripts/{id}', {
          params: { path: { id } },
          body,
          headers: scope.headers,
        }),
      ),
    onMutate: sentFrom(scope),
    onSuccess: (transcript, _body, context) => stored(context.sentAs, transcript),
  })
}

export function useDeleteTranscript(scope: Scoped) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      unwrap(
        fetchClient.DELETE('/api/v1/transcripts/{id}', { params: { path: { id } }, headers: scope.headers }),
      ),
    onMutate: sentFrom(scope),
    onSuccess: (_result, id, context) => {
      queryClient.removeQueries({ queryKey: transcriptKeys.one(context.sentAs, id) })
      void queryClient.invalidateQueries({ queryKey: transcriptKeys.list(context.sentAs) })
    },
  })
}

/** Changes who speaks in a recording. */
export function useRenameSpeaker(scope: Scoped, id: string) {
  const stored = useStored()
  return useMutation({
    mutationFn: ({ recordingId, speaker }: { recordingId: string; speaker: string }) =>
      unwrap(
        fetchClient.PUT('/api/v1/transcripts/{id}/recordings/{recordingId}', {
          params: { path: { id, recordingId } },
          body: { speaker },
          headers: scope.headers,
        }),
      ),
    onMutate: sentFrom(scope),
    onSuccess: (transcript, _variables, context) => stored(context.sentAs, transcript),
  })
}

export function useTranscribeAgain(scope: Scoped, id: string) {
  const stored = useStored()
  return useMutation({
    mutationFn: (recordingId: string) =>
      unwrap(
        fetchClient.POST('/api/v1/transcripts/{id}/recordings/{recordingId}/transcribe', {
          params: { path: { id, recordingId } },
          headers: scope.headers,
        }),
      ),
    onMutate: sentFrom(scope),
    onSuccess: (transcript, _recordingId, context) => stored(context.sentAs, transcript),
  })
}

export function useDeleteRecording(scope: Scoped, id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (recordingId: string) =>
      unwrap(
        fetchClient.DELETE('/api/v1/transcripts/{id}/recordings/{recordingId}', {
          params: { path: { id, recordingId } },
          headers: scope.headers,
        }),
      ),
    onMutate: sentFrom(scope),
    onSuccess: async (_result, _recordingId, context) => {
      await queryClient.invalidateQueries({ queryKey: transcriptKeys.all(context.sentAs) })
    },
  })
}

/** Corrects a line, or deletes it when there is no text. */
export function useEditLine(scope: Scoped, id: string) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: async ({ line, text }: { line: TranscriptLine; text: string | null }) => {
      const params = { path: { id, recordingId: line.recordingId, seq: line.seq } }
      const at = '/api/v1/transcripts/{id}/recordings/{recordingId}/lines/{seq}' as const
      if (text === null) await unwrap(fetchClient.DELETE(at, { params, headers: scope.headers }))
      else await unwrap(fetchClient.PUT(at, { params, body: { text }, headers: scope.headers }))
    },
    onMutate: sentFrom(scope),
    // A session has thousands of lines: the one that changed is changed here, not all read again.
    onSuccess: (_result, { line, text }, context) => {
      queryClient.setQueryData<Transcript>(transcriptKeys.one(context.sentAs, id), (current) => {
        if (!current) return current
        const same = (item: TranscriptLine) => item.recordingId === line.recordingId && item.seq === line.seq
        return {
          ...current,
          lines:
            text === null
              ? current.lines.filter((item) => !same(item))
              : current.lines.map((item) => (same(item) ? { ...item, text, edited: true } : item)),
        }
      })
    },
  })
}

// ---- sound -------------------------------------------------------------------------------------

/** Where a recording is played from. */
export function soundUrl(id: string, recordingId: string): string {
  return `/api/v1/transcripts/${encodeURIComponent(id)}/recordings/${encodeURIComponent(recordingId)}/audio`
}

/** The DM stopped the upload. */
export class UploadStopped extends Error {
  constructor() {
    super('The upload was stopped.')
    this.name = 'UploadStopped'
  }
}

function parse(text: string): unknown {
  try {
    return JSON.parse(text)
  } catch {
    return undefined
  }
}

/**
 * Uploads one player's recording: the file itself as the body, so that the server can pass it on as
 * it arrives. XMLHttpRequest rather than fetch, because only it reports how far an upload is.
 */
export function uploadRecording(
  id: string,
  speaker: string,
  file: File,
  onProgress: (sent: number) => void,
): { done: Promise<Transcript>; stop: () => void } {
  const xhr = new XMLHttpRequest()
  const query = new URLSearchParams({ speaker, fileName: file.name })
  const done = new Promise<Transcript>((resolve, reject) => {
    xhr.open('POST', `/api/v1/transcripts/${encodeURIComponent(id)}/recordings?${query}`)
    xhr.setRequestHeader('Content-Type', 'application/octet-stream')
    xhr.upload.onprogress = (event) => onProgress(event.loaded)
    xhr.onload = () => {
      const body = parse(xhr.responseText)
      if (xhr.status >= 200 && xhr.status < 300 && body !== undefined) resolve(body as Transcript)
      else if (isEnvelope(body))
        reject(new ApiRequestError(xhr.status, body.error.code, body.error.message, body.error.field))
      else reject(new ApiRequestError(xhr.status, 'unknown', xhr.statusText))
    }
    xhr.onerror = () => reject(new ApiRequestError(0, 'network', 'The server could not be reached.'))
    xhr.onabort = () => reject(new UploadStopped())
    xhr.send(file)
  })
  return { done, stop: () => xhr.abort() }
}
