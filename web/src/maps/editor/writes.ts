import { useQueryClient } from '@tanstack/react-query'
import { useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react'

import { mapChanged, type MapView } from '@/api/maps'
import type { ViewerScope } from '@/api/viewer'
import { type FormError, useErrorMessage } from '@/lib/errors'

import { useUnsaved } from './unsaved'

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
  const inFlight = useRef(new Set<Promise<unknown>>())
  const latest = useRef({ queryClient, scope, toMessage })
  useLayoutEffect(() => {
    latest.current = { queryClient, scope, toMessage }
  })
  // Closing the tab mid-write loses it; leaving the editor waits for the answers.
  useUnsaved({
    unsaved: () => inFlight.current.size > 0,
    // Answered either way: a refused write is the field's to report, not a reason to stop.
    settled: () => Promise.allSettled([...inFlight.current]),
  })

  /** Files a reply under the key of the viewer its write was sent as. */
  const replied = useCallback((sentAs: ViewerScope, map: MapView, done?: string) => {
    mapChanged(latest.current.queryClient, sentAs, map)
    if (inFlight.current.size === 0) setState({ kind: 'saved', message: done })
  }, [])

  const changed = useCallback(
    (map: MapView, done?: string) => replied(latest.current.scope, map, done),
    [replied],
  )

  const write = useCallback<MapWrite>(
    async (run, mapOf, done) => {
      setState({ kind: 'saving' })
      // Who the write is sent as, for its reply: never a viewer switched to meanwhile.
      const sentAs = latest.current.scope
      // Sent now; a request that throws at once fails like one refused.
      const sent = (async () => run())()
      inFlight.current.add(sent)
      try {
        const reply = await sent
        inFlight.current.delete(sent)
        replied(sentAs, mapOf(reply), done)
        return { ok: true, reply }
      } catch (error) {
        inFlight.current.delete(sent)
        const failure = latest.current.toMessage(error)
        setState({ kind: 'error', message: failure.message })
        return { ok: false, error: failure }
      }
    },
    [replied],
  )

  return useMemo(() => ({ state, write, changed, announce: setState }), [state, write, changed])
}
