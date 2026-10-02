import { createContext, useContext, useLayoutEffect, useRef } from 'react'

/**
 * Something in the map editor that saves on its own: a field waiting for typing to pause, a choice
 * waiting for the arrow keys to rest, a queue of writes. Each function reads refs, never props or
 * state, so it answers for now, not for the last render.
 */
export interface UnsavedSource {
  /** Something here hasn't reached the server: it waits, is being sent, or was refused. */
  unsaved: () => boolean
  /** Sends what waits now (a timer cut short, a refused save tried again). */
  flush?: () => void
  /** Resolves once what has been sent is answered. */
  settled?: () => Promise<unknown>
}

/** What `UnsavedChangesGuard` offers the editor inside it. */
export interface EditorGuard {
  register: (source: UnsavedSource) => () => void
  /** Leaves the editor another way than a link (e.g. "Preview as player"), asking first like one. */
  leave: (go: () => void) => void
}

export const EditorGuardContext = createContext<EditorGuard | null>(null)

/** Lets the editor's guard know about `source` while mounted. Outside the editor, does nothing. */
export function useUnsaved(source: UnsavedSource): void {
  const guard = useContext(EditorGuardContext)
  const latest = useRef(source)
  useLayoutEffect(() => {
    latest.current = source
  })
  const register = guard?.register
  useLayoutEffect(() => {
    if (!register) return
    return register({
      unsaved: () => latest.current.unsaved(),
      flush: () => latest.current.flush?.(),
      settled: () => latest.current.settled?.() ?? Promise.resolve(),
    })
  }, [register])
}

/** Leaves the editor through its guard; outside one, just goes. */
export function useLeaveEditor(): (go: () => void) => void {
  const guard = useContext(EditorGuardContext)
  return guard?.leave ?? ((go) => go())
}
