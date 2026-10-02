import { useQueryClient } from '@tanstack/react-query'
import { useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react'

import { mapChanged, type MapView } from '@/api/maps'
import type { ViewerScope } from '@/api/viewer'
import { type FormError, useErrorMessage } from '@/lib/errors'

/** What the editor's status line says. */
export type SaveState =
  | { kind: 'idle' }
  | { kind: 'saving' }
  | { kind: 'saved'; message?: string | undefined }
  | { kind: 'error'; message: string }

export type WriteResult<T> = { ok: true; reply: T } | { ok: false; error: FormError }

/**
 * Sends one DM write. `mapOf` picks the map out of the reply (every write answers with the map as
 * the DM now sees it), which then replaces the cached one. `done` is what the status line says
 * afterwards (default: "Saved").
 */
export type MapWrite = <T>(
  run: () => Promise<T>,
  mapOf: (reply: T) => MapView,
  done?: string,
) => Promise<WriteResult<T>>

export interface MapWrites {
  state: SaveState
  write: MapWrite
  /** A panel's own write went through: its reply replaces the cached map. */
  changed: (map: MapView, done?: string) => void
  /** Says something on the status line (e.g. a failed drag, or an image that is ready). */
  announce: (state: SaveState) => void
}

/** The map editor's writes and its status line (saving, saved, or what went wrong). */
export function useMapWrites(scope: ViewerScope): MapWrites {
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const [state, setState] = useState<SaveState>({ kind: 'idle' })
  // Several writes can be under way (a drag while a description saves); "Saved" waits for all.
  const inFlight = useRef(0)
  const latest = useRef({ queryClient, scope, toMessage })
  useLayoutEffect(() => {
    latest.current = { queryClient, scope, toMessage }
  })

  const changed = useCallback((map: MapView, done?: string) => {
    mapChanged(latest.current.queryClient, latest.current.scope, map)
    if (inFlight.current === 0) setState({ kind: 'saved', message: done })
  }, [])

  const write = useCallback<MapWrite>(
    async (run, mapOf, done) => {
      inFlight.current += 1
      setState({ kind: 'saving' })
      try {
        const reply = await run()
        inFlight.current -= 1
        changed(mapOf(reply), done)
        return { ok: true, reply }
      } catch (error) {
        inFlight.current -= 1
        const failure = latest.current.toMessage(error)
        setState({ kind: 'error', message: failure.message })
        return { ok: false, error: failure }
      }
    },
    [changed],
  )

  return useMemo(() => ({ state, write, changed, announce: setState }), [state, write, changed])
}
