import { useQueryClient } from '@tanstack/react-query'
import { useEffect, useRef, useState } from 'react'

import { transcriptKeys, uploadRecording, UploadStopped } from '@/api/transcripts'
import { useViewerScope } from '@/api/viewer'

import { speakerOf } from './text'

/** What a chosen file is doing. A file that arrived leaves the list: it is a recording then. */
export type FileState = 'chosen' | 'waiting' | 'sending' | 'stopped' | 'failed'

export interface ChosenFile {
  key: number
  file: File
  speaker: string
  state: FileState
  /** The bytes sent so far. */
  sent: number
  error?: unknown
}

export interface RecordingUploads {
  files: readonly ChosenFile[]
  /** Files are waiting or being sent. */
  busy: boolean
  choose: (files: readonly File[]) => void
  rename: (key: number, speaker: string) => void
  /** Leaves a file out that isn't being sent. */
  leaveOut: (key: number) => void
  /** Sends every file that isn't sent yet, one after the other. */
  start: () => void
  /** Stops the file that is being sent, or one that waits. */
  stop: (key: number) => void
}

/**
 * The recordings a DM adds: chosen files with a name for each, then sent one after the other, since
 * a session's files have hundreds of megabytes. Leaving the page stops them.
 */
export function useRecordingUploads(transcriptId: string): RecordingUploads {
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const [files, setFiles] = useState<ChosenFile[]>([])
  // The queue reads the list after every file, so it lives in a ref and the state follows it.
  const list = useRef<ChosenFile[]>([])
  const sending = useRef<{ key: number; stop: () => void } | null>(null)
  const alive = useRef(true)
  const nextKey = useRef(0)

  useEffect(() => {
    alive.current = true
    return () => {
      alive.current = false
      sending.current?.stop()
    }
  }, [])

  const set = (next: ChosenFile[]) => {
    list.current = next
    if (alive.current) setFiles(next)
  }
  const patch = (key: number, change: Partial<ChosenFile>) =>
    set(list.current.map((item) => (item.key === key ? { ...item, ...change } : item)))

  const run = async () => {
    for (;;) {
      const next = list.current.find((item) => item.state === 'waiting')
      if (!next || !alive.current) return
      patch(next.key, { state: 'sending', sent: 0, error: undefined })
      const upload = uploadRecording(transcriptId, next.speaker.trim(), next.file, (sent) =>
        patch(next.key, { sent }),
      )
      sending.current = { key: next.key, stop: upload.stop }
      try {
        const transcript = await upload.done
        set(list.current.filter((item) => item.key !== next.key))
        queryClient.setQueryData(transcriptKeys.one(scope, transcriptId), transcript)
        void queryClient.invalidateQueries({ queryKey: transcriptKeys.list(scope) })
      } catch (error) {
        patch(next.key, error instanceof UploadStopped ? { state: 'stopped' } : { state: 'failed', error })
      } finally {
        sending.current = null
      }
    }
  }

  return {
    files,
    busy: files.some((item) => item.state === 'waiting' || item.state === 'sending'),
    choose: (chosen) =>
      set([
        ...list.current,
        ...chosen.map((file): ChosenFile => ({
          key: nextKey.current++,
          file,
          speaker: speakerOf(file.name),
          state: 'chosen',
          sent: 0,
        })),
      ]),
    rename: (key, speaker) => patch(key, { speaker }),
    leaveOut: (key) => set(list.current.filter((item) => item.key !== key)),
    start: () => {
      const idle = sending.current === null
      set(
        list.current.map((item) =>
          item.state === 'sending' ? item : { ...item, state: 'waiting', error: undefined },
        ),
      )
      if (idle) void run()
    },
    stop: (key) => {
      if (sending.current?.key === key) sending.current.stop()
      else patch(key, { state: 'stopped' })
    },
  }
}
