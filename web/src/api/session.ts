import { forgetRagTab } from '@rag-module'
import { queryOptions, type QueryClient } from '@tanstack/react-query'
import { useLocation, useRouter } from '@tanstack/react-router'
import { useEffect, useState } from 'react'

import { setCurrentUniverse } from '@/lib/currentUniverse'

import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'

export type Me = components['schemas']['MeView']
export type Role = components['schemas']['Role']
/** Signed in with a new recovery key to save: after setup, or after using the old key (ADR-157). */
export type SignedInWithKey = components['schemas']['SignedInWithKeyView']

/** The signed-in account, or `null` when there is no session. */
export const meQueryOptions = queryOptions({
  queryKey: ['me'],
  queryFn: async (): Promise<Me | null> => {
    const { data, response } = await fetchClient.GET('/api/v1/auth/me')
    if (response.status === 401) return null
    if (!response.ok || !data) throw new Error(`Could not load the session (${response.status})`)
    return data
  },
  staleTime: 60_000,
})

export const setupStatusQueryOptions = queryOptions({
  queryKey: ['setup-status'],
  queryFn: () => unwrap(fetchClient.GET('/api/v1/auth/setup-status')),
})

/**
 * Switches the cached identity. Everything cached for the previous account is dropped first, so
 * no page can show data fetched for someone else.
 */
export function startSession(queryClient: QueryClient, me: Me): void {
  queryClient.clear()
  queryClient.setQueryData(meQueryOptions.queryKey, me)
}

/**
 * Signs the browser out of everything cached: the queries, the universe the navigation
 * remembered, which may be one the next account on this browser must not know of (INV-4), and what
 * an optional module remembered in this tab.
 */
export function endSession(queryClient: QueryClient): void {
  queryClient.clear()
  queryClient.setQueryData(meQueryOptions.queryKey, null)
  setCurrentUniverse(null)
  forgetRagTab()
}

/** Reads a one-time `#token=…` from the address (setup, invite and reset links). Pure. */
export function readFragmentToken(hash: string = window.location.hash): string | null {
  const match = /(?:^#|&)token=([A-Za-z0-9_-]+)/.exec(hash)
  return match?.[1] ?? null
}

/**
 * The one-time token from `#token=…`, kept for the life of the page, and removed from the address
 * bar so it doesn't linger in history. Follows same-document fragment changes (a link pasted into
 * an already open tab).
 */
export function useFragmentToken(): string | null {
  const router = useRouter()
  const hash = useLocation({ select: (location) => location.hash })
  const fromHash = readFragmentToken(hash ? `#${hash}` : '')
  const [token, setToken] = useState<string | null>(() => fromHash ?? readFragmentToken())
  // Derive state from the location during render (React's pattern for props that change).
  if (fromHash && fromHash !== token) setToken(fromHash)

  useEffect(() => {
    if (fromHash) {
      // Same path, no hash: the page stays mounted and the history entry is replaced.
      void router.navigate({ href: window.location.pathname + window.location.search, replace: true })
    }
  }, [fromHash, router])

  return token ?? fromHash
}
