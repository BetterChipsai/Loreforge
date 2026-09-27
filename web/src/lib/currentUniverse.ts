import { useSyncExternalStore } from 'react'

/** The universe the navigation shows, remembered per browser (SPEC §3: universe switcher). */
const KEY = 'loreforge.universe'
const listeners = new Set<() => void>()

function read(): string | null {
  try {
    return localStorage.getItem(KEY)
  } catch {
    return null
  }
}

let current: string | null = read()

export function setCurrentUniverse(id: string | null): void {
  if (id === current) return
  current = id
  try {
    if (id) localStorage.setItem(KEY, id)
    else localStorage.removeItem(KEY)
  } catch {
    // Unavailable storage just means the choice isn't remembered.
  }
  listeners.forEach((listener) => listener())
}

export function useCurrentUniverse(): string | null {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    () => current,
  )
}
