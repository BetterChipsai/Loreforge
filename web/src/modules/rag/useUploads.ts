import { useQueryClient } from '@tanstack/react-query'
import { useCallback, useEffect, useRef, useState } from 'react'

import { useViewerScope } from '@/api/viewer'

import { checkRagUpload, ragKeys } from './api/client'
import { UploadAborted, uploadBook } from './api/upload'

const MIB = 1024 * 1024
/** The smallest PDF: its `%PDF-` header. */
const MIN_PDF = 5

export type UploadState = 'waiting' | 'checking' | 'uploading' | 'reading' | 'refused' | 'failed' | 'aborted'

/** Why a file wasn't taken: found here before asking the server, or the server's answer. */
export type UploadProblem =
  { kind: 'notPdf' } | { kind: 'tooLarge' } | { kind: 'tooSmall' } | { kind: 'error'; error: unknown }

export interface UploadItem {
  key: number
  name: string
  size: number
  state: UploadState
  /** Bytes sent so far, of `total`. */
  loaded: number
  total: number
  /** The job reading the book, once uploaded. */
  jobId?: string
  problem?: UploadProblem
}

/** What can be told without the server: a PDF's name, and its size against the server's limit. */
export function checkFile(file: { name: string; size: number }, maxUploadMb: number): UploadProblem | null {
  if (!/\.pdf$/i.test(file.name)) return { kind: 'notPdf' }
  if (file.size < MIN_PDF) return { kind: 'tooSmall' }
  if (maxUploadMb > 0 && file.size > maxUploadMb * MIB) return { kind: 'tooLarge' }
  return null
}

export interface Uploads {
  items: readonly UploadItem[]
  add: (files: readonly File[]) => void
  /** Aborts a file that is waiting or being uploaded. */
  abort: (key: number) => void
}

/**
 * Book uploads, one file after another (the server takes one at a time): each is checked first,
 * so a refused file isn't sent at all, then sent with progress. Reading it is the service's job;
 * the item then follows that job.
 */
export function useUploads(maxUploadMb: number): Uploads {
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const [items, setItems] = useState<UploadItem[]>([])
  const files = useRef(new Map<number, File>())
  const queue = useRef<number[]>([])
  const running = useRef(false)
  const current = useRef<{ key: number; abort: () => void } | null>(null)
  const alive = useRef(true)
  const nextKey = useRef(0)

  useEffect(() => {
    alive.current = true
    return () => {
      // Leaving the page stops the upload: nobody would see how it ends.
      alive.current = false
      queue.current = []
      current.current?.abort()
    }
  }, [])

  const update = useCallback((key: number, patch: Partial<UploadItem>) => {
    setItems((list) => list.map((item) => (item.key === key ? { ...item, ...patch } : item)))
  }, [])

  const uploadOne = useCallback(
    async (key: number, file: File) => {
      const problem = checkFile(file, maxUploadMb)
      if (problem) {
        update(key, { state: 'refused', problem })
        return
      }
      update(key, { state: 'checking' })
      try {
        await checkRagUpload(file.name, file.size)
      } catch (error) {
        update(key, { state: 'refused', problem: { kind: 'error', error } })
        return
      }
      if (!alive.current) return
      const upload = uploadBook(file, (loaded, total) => update(key, { loaded, total }))
      current.current = { key, abort: upload.abort }
      update(key, { state: 'uploading', loaded: 0, total: file.size })
      try {
        const job = await upload.done
        update(key, { state: 'reading', jobId: job.id, loaded: file.size })
        void queryClient.invalidateQueries({ queryKey: ragKeys.jobs(scope) })
        void queryClient.invalidateQueries({ queryKey: ragKeys.status(scope) })
      } catch (error) {
        update(
          key,
          error instanceof UploadAborted
            ? { state: 'aborted' }
            : { state: 'failed', problem: { kind: 'error', error } },
        )
      } finally {
        current.current = null
      }
    },
    [maxUploadMb, queryClient, scope, update],
  )

  const pump = useCallback(async () => {
    if (running.current) return
    running.current = true
    try {
      for (let key = queue.current.shift(); key !== undefined; key = queue.current.shift()) {
        const file = files.current.get(key)
        if (file && alive.current) await uploadOne(key, file)
        files.current.delete(key)
      }
    } finally {
      running.current = false
    }
  }, [uploadOne])

  const add = useCallback(
    (chosen: readonly File[]) => {
      const added = chosen.map((file): UploadItem => {
        const key = nextKey.current++
        files.current.set(key, file)
        queue.current.push(key)
        return { key, name: file.name, size: file.size, state: 'waiting', loaded: 0, total: file.size }
      })
      setItems((list) => [...list, ...added])
      void pump()
    },
    [pump],
  )

  const abort = useCallback(
    (key: number) => {
      if (current.current?.key === key) {
        current.current.abort()
      } else if (queue.current.includes(key)) {
        queue.current = queue.current.filter((queued) => queued !== key)
        files.current.delete(key)
        update(key, { state: 'aborted' })
      }
    },
    [update],
  )

  return { items, add, abort }
}
