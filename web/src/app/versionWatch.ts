import type { Middleware } from 'openapi-fetch'
import { useSyncExternalStore } from 'react'

/** The response header naming the version of the server that answered (ADR-141). */
export const VERSION_HEADER = 'x-loreforge-version'

/**
 * The version that served this page, from the `<meta name="loreforge-version">` the server writes
 * into it. Undefined in the Vite dev server, whose page names none.
 */
export function readPageVersion(doc: Document = document): string | undefined {
  const value = doc.querySelector<HTMLMetaElement>('meta[name="loreforge-version"]')?.content.trim()
  return value || undefined
}

/**
 * Notices when the server was updated while this page was open: each API response names the version
 * that answered it, and once one isn't the version the page was loaded from, the app's code no
 * longer matches the server's. The page then asks to be reloaded, and never reloads by itself: an
 * editor may hold text that isn't saved yet.
 */
export interface VersionWatch {
  /** The openapi-fetch middleware that compares each response's version with the page's. */
  readonly middleware: Middleware
  /** Whether a response came from another version, and nothing else is about to reload the page. */
  readonly updated: () => boolean
  /**
   * The version the last response that named one came from, whatever it answered and whether or not
   * the banner is held: the Updates page tells by it that the server is back on another version,
   * even when that version refuses the request it asked.
   */
  readonly answered: () => string | undefined
  readonly subscribe: (listener: () => void) => () => void
  /**
   * Keeps the banner hidden until the returned function is called: the Updates page, following an
   * install it started, reloads by itself once the server is back.
   */
  readonly hold: () => () => void
}

export function createVersionWatch(pageVersion: string | undefined): VersionWatch {
  let changed = false
  let last: string | undefined
  let holds = 0
  const listeners = new Set<() => void>()
  const emit = () => {
    for (const listener of listeners) listener()
  }

  return {
    middleware: {
      onResponse({ response }) {
        // Test doubles of a response may come without headers.
        const answered = response.headers?.get(VERSION_HEADER)?.trim()
        if (answered) last = answered
        if (changed || !pageVersion || !answered || answered === pageVersion) return
        changed = true
        emit()
      },
    },
    updated: () => changed && holds === 0,
    answered: () => last,
    subscribe(listener) {
      listeners.add(listener)
      return () => {
        listeners.delete(listener)
      }
    },
    hold() {
      holds += 1
      emit()
      let released = false
      return () => {
        if (released) return
        released = true
        holds -= 1
        emit()
      }
    },
  }
}

/** The app's watch, registered on both API clients where they are made (`api/client.ts`, the rag module's `api/fetch.ts`). */
export const versionWatch = createVersionWatch(readPageVersion())

/** Whether the server was updated since this page loaded (and the page should be reloaded). */
export function useServerUpdated(watch: VersionWatch = versionWatch): boolean {
  return useSyncExternalStore(watch.subscribe, watch.updated, () => false)
}

/**
 * Browsers' and Vite's messages for a code chunk that could not be loaded: one that is gone, or one
 * whose request failed (browsers word both alike). Nothing reloads the page on Vite's
 * `vite:preloadError`, which also fires for a link that was only hovered (the router preloads on
 * intent): on a real navigation TanStack Router's lazy routes reload once for a chunk that couldn't
 * be loaded themselves (guarded per message in session storage), also while the server restarts,
 * when that reload lands on the browser's error page as any reload then would; after that the
 * route's error offers a reload (`RouteError`).
 */
const CHUNK_ERRORS = [
  'Failed to fetch dynamically imported module',
  'error loading dynamically imported module',
  'Importing a module script failed',
  'Unable to preload CSS for',
]

/** Whether `error` says a code chunk of this page's build could not be loaded. */
export function isChunkLoadError(error: unknown): boolean {
  if (!(error instanceof Error)) return false
  return error.name === 'ChunkLoadError' || CHUNK_ERRORS.some((start) => error.message.startsWith(start))
}
