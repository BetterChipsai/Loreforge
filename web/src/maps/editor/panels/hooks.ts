import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'

import type { MapView } from '@/api/maps'

import { useUnsaved } from '../unsaved'

/** A write that failed, and what it was about (a layer's id, say), so the error shows there. */
export interface WriteFailure {
  error: unknown
  where: string | undefined
}

export interface MapWrites {
  /**
   * Queues a write. Writes run one at a time, in the order they were made, so a later change never
   * lands before an earlier one. A task answers with the map as the DM now sees it (or `null` when
   * there was nothing to send); the reply goes to `onChanged`. Resolves with the reply, or `null`
   * when the write failed.
   */
  run: (task: () => Promise<MapView | null>, where?: string) => Promise<MapView | null>
  /** Something is being sent. */
  saving: boolean
  failure: WriteFailure | null
}

export function useMapWrites(onChanged: (map: MapView) => void): MapWrites {
  const changed = useRef(onChanged)
  useLayoutEffect(() => {
    changed.current = onChanged
  })
  const queue = useRef<Promise<unknown>>(Promise.resolve())
  const [active, setActive] = useState(0)
  const waiting = useRef(0)
  const [failure, setFailure] = useState<WriteFailure | null>(null)
  // Closing the tab loses what is queued; leaving the editor waits for it.
  useUnsaved({ unsaved: () => waiting.current > 0, settled: () => queue.current })

  const run = useCallback((task: () => Promise<MapView | null>, where?: string) => {
    setActive((count) => count + 1)
    waiting.current += 1
    const next = queue.current.then(async () => {
      try {
        const view = await task()
        if (view) changed.current(view)
        // A success clears the error shown at the same place; others stay until dealt with.
        setFailure((current) => (current && current.where === where ? null : current))
        return view
      } catch (error) {
        setFailure({ error, where })
        return null
      } finally {
        waiting.current -= 1
        setActive((count) => count - 1)
      }
    })
    queue.current = next
    return next
  }, [])

  return { run, saving: active > 0, failure }
}

export interface LatestMap {
  /** The newest map the panel knows of. */
  latest: { readonly current: MapView }
  /** Hands a reply on (to the editor's cache) and remembers it as the newest. */
  changed: (map: MapView) => void
}

/**
 * The newest map a panel knows of: the reply to its own last write as soon as it arrives, else the
 * map it was given (which catches up once the cache does). A write waiting in the queue builds on
 * this, so it includes the writes queued before it (two quick moves both count).
 */
export function useLatestMap(map: MapView, onChanged: (map: MapView) => void): LatestMap {
  const latest = useRef(map)
  useLayoutEffect(() => {
    latest.current = map
  }, [map])
  const changed = useCallback(
    (view: MapView) => {
      latest.current = view
      onChanged(view)
    },
    [onChanged],
  )
  return { latest, changed }
}

export interface PendingValue<T> {
  /** The choice while it is on its way, else the server's value. */
  value: T
  choose: (value: T) => void
  /** Shows the server's value again (after a failed write). */
  clear: () => void
}

/**
 * A choice shown while its write is under way, so a control doesn't jump back before the reply
 * arrives. It gives way to the server's value as soon as that matches, or when cleared.
 */
export function usePendingValue<T>(server: T, same: (a: T, b: T) => boolean = Object.is): PendingValue<T> {
  const [choice, setChoice] = useState<{ value: T } | null>(null)
  const settled = choice !== null && same(choice.value, server)
  // The reply is in: from now on the server's value shows (and later changes to it, too).
  if (settled) setChoice(null)
  const choose = useCallback((value: T) => setChoice({ value }), [])
  const clear = useCallback(() => setChoice(null), [])
  return { value: choice && !settled ? choice.value : server, choose, clear }
}

/**
 * Runs the newest call per key once calls pause for `delay` ms (sliders, arrow keys through
 * radio buttons). Calls still waiting when the panel goes away run right then, so nothing is lost.
 */
export function useDebounced(delay: number): (key: string, fn: () => void) => void {
  const waiting = useRef(new Map<string, { timer: number; fn: () => void }>())
  const runAll = useCallback(() => {
    const calls = waiting.current
    for (const call of calls.values()) {
      window.clearTimeout(call.timer)
      call.fn()
    }
    calls.clear()
  }, [])
  useEffect(() => runAll, [runAll])
  // Closing the tab loses what waits; leaving the editor runs it at once.
  useUnsaved({ unsaved: () => waiting.current.size > 0, flush: runAll })
  return useCallback(
    (key: string, fn: () => void) => {
      const calls = waiting.current
      const previous = calls.get(key)
      if (previous) window.clearTimeout(previous.timer)
      const timer = window.setTimeout(() => {
        calls.delete(key)
        fn()
      }, delay)
      calls.set(key, { timer, fn })
    },
    [delay],
  )
}
