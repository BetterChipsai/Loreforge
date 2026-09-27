import { useQuery } from '@tanstack/react-query'
import { useSyncExternalStore } from 'react'

import { meQueryOptions } from './session'

/**
 * "View as player" (SPEC §4): a DM can look at the wiki exactly as one player sees it. The choice
 * lives per browser tab. Every content request then carries `X-View-As`, and every content query
 * key carries the effective viewer, so cached answers for one viewer are never shown to another.
 */
const STORAGE_KEY = 'loreforge.viewAs'
const listeners = new Set<() => void>()

function read(): string | null {
  try {
    return sessionStorage.getItem(STORAGE_KEY)
  } catch {
    return null
  }
}

let current: string | null = read()

export function setViewAs(playerId: string | null): void {
  current = playerId
  try {
    if (playerId) sessionStorage.setItem(STORAGE_KEY, playerId)
    else sessionStorage.removeItem(STORAGE_KEY)
  } catch {
    // Storage may be unavailable (private mode); the in-memory choice still applies.
  }
  listeners.forEach((listener) => listener())
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

/** The player the DM is viewing as in this tab, if any. */
export function useViewAsId(): string | null {
  return useSyncExternalStore(subscribe, () => current)
}

/** Who content is fetched for: the key part for queries and the headers for requests. */
export interface ViewerScope {
  key: string
  headers: Record<string, string>
  /** The signed-in account is a DM and isn't viewing as a player. */
  isDm: boolean
  viewingAs: string | null
}

export function scopeFor(
  me: { id: string; role: 'dm' | 'player' } | null | undefined,
  viewAs: string | null,
): ViewerScope {
  if (me?.role === 'dm' && viewAs) {
    return { key: `as:${viewAs}`, headers: { 'X-View-As': viewAs }, isDm: false, viewingAs: viewAs }
  }
  return {
    key: me?.role === 'dm' ? 'dm' : (me?.id ?? 'anonymous'),
    headers: {},
    isDm: me?.role === 'dm',
    viewingAs: null,
  }
}

export function useViewerScope(): ViewerScope {
  const { data: me } = useQuery(meQueryOptions)
  const viewAs = useViewAsId()
  return scopeFor(me, viewAs)
}
