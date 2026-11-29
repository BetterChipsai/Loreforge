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

/** A change the editor shows over the cached map while its write is under way (a drag, say). */
export type MapPatch = (map: MapView) => MapView

export interface MapWrites {
  state: SaveState
  write: MapWrite
  /** A panel's own write went through: its reply replaces the cached map. */
  changed: (map: MapView, done?: string) => void
  /** Says something on the status line (e.g. a failed drag, or an image that is ready). */
  announce: (state: SaveState) => void
  /**
   * Shows `patch` over the map at once, until the function it returns releases it. Release it in a
   * `finally` once the write it stands for is answered, either way. The cache only ever holds what
   * the server said, so neither a read of the map nor another write's reply can put the change
   * back while it is held, and a refused write needs no undo: releasing it shows the server's map.
   */
  hold: (patch: MapPatch) => () => void
  /**
   * The map as the editor shows it: `map` with every hold applied, oldest first (the same object
   * when nothing is held). It is the `select` of the editor's map query, and a new function
   * whenever a hold is taken or released, so the query applies it again.
   */
  held: (map: MapView) => MapView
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

  // Each hold under a token of its own, in the order they were taken.
  const [holds, setHolds] = useState<ReadonlyMap<number, MapPatch>>(() => new Map())
  const nextHold = useRef(0)
  const hold = useCallback((patch: MapPatch) => {
    const token = nextHold.current
    nextHold.current += 1
    setHolds((current) => new Map(current).set(token, patch))
    let released = false
    return () => {
      if (released) return
      released = true
      setHolds((current) => {
        const next = new Map(current)
        next.delete(token)
        return next
      })
    }
  }, [])
  const held = useCallback(
    (map: MapView) => [...holds.values()].reduce((current, patch) => patch(current), map),
    [holds],
  )

  return useMemo(
    () => ({ state, write, changed, announce: setState, hold, held }),
    [state, write, changed, hold, held],
  )
}

/** One queue of writes: each is sent once the one before it is answered. */
class WriteQueue {
  /** Settles once every write so far is answered. */
  last: Promise<unknown> = Promise.resolve()
  waiting = 0

  send<T>(write: MapWrite, run: () => Promise<T>, mapOf: (reply: T) => MapView, done?: string) {
    this.waiting += 1
    const next = this.last.then(() => write(run, mapOf, done))
    const settle = () => {
      this.waiting -= 1
    }
    // A write answers either way; should one ever throw, the queue still goes on.
    this.last = next.then(settle, settle)
    return next
  }
}

/** The writes `useSerialWrite` made: already one at a time. */
const serialWrites = new WeakSet<MapWrite>()

/**
 * `write`, one at a time in the order the writes were made: each reply is the whole map, so an older
 * one landing last would undo a newer change. For a panel's fields, or for the canvas's drags. Until
 * the queue is empty, leaving the editor waits for it. A `write` that is already serial (the
 * editor's queue, handed to a panel) is used as it is: a queue of its own on top would send a
 * panel's write only once its previous one is answered, after a drag made in between.
 */
export function useSerialWrite(write: MapWrite): MapWrite {
  const [queue] = useState(() => new WriteQueue())
  const queued = useMemo(() => {
    const serial: MapWrite = (run, mapOf, done) => queue.send(write, run, mapOf, done)
    serialWrites.add(serial)
    return serial
  }, [queue, write])
  useUnsaved({ unsaved: () => queue.waiting > 0, settled: () => queue.last })
  return serialWrites.has(write) ? write : queued
}
