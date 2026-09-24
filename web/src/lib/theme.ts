import { useSyncExternalStore } from 'react'

/** Keep in sync with public/theme-init.js (storage key and resolution rules). */
export const THEME_STORAGE_KEY = 'lf-theme'

export const themePreferences = ['system', 'light', 'dark'] as const
export type ThemePreference = (typeof themePreferences)[number]
export type ResolvedTheme = 'light' | 'dark'

export function resolveTheme(preference: ThemePreference, systemPrefersDark: boolean): ResolvedTheme {
  if (preference === 'system') return systemPrefersDark ? 'dark' : 'light'
  return preference
}

export function parsePreference(value: string | null): ThemePreference {
  return themePreferences.find((option) => option === value) ?? 'system'
}

export function readThemePreference(): ThemePreference {
  try {
    return parsePreference(window.localStorage.getItem(THEME_STORAGE_KEY))
  } catch {
    return 'system'
  }
}

// A single module-level store, so every consumer sees the same preference and there is exactly
// one matchMedia listener no matter how many components use the theme.
let current: ThemePreference = typeof window === 'undefined' ? 'system' : readThemePreference()
const listeners = new Set<() => void>()
let teardown: (() => void) | undefined

function systemPrefersDark(): boolean {
  return window.matchMedia('(prefers-color-scheme: dark)').matches
}

function apply(): void {
  document.documentElement.dataset.theme = resolveTheme(current, systemPrefersDark())
}

function emit(): void {
  apply()
  for (const listener of listeners) listener()
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  if (listeners.size === 1) {
    const media = window.matchMedia('(prefers-color-scheme: dark)')
    const onSystemChange = () => {
      if (current === 'system') apply()
    }
    // Another tab changed the preference.
    const onStorage = (event: StorageEvent) => {
      if (event.key === THEME_STORAGE_KEY) {
        current = parsePreference(event.newValue)
        emit()
      }
    }
    media.addEventListener('change', onSystemChange)
    window.addEventListener('storage', onStorage)
    teardown = () => {
      media.removeEventListener('change', onSystemChange)
      window.removeEventListener('storage', onStorage)
    }
  }
  return () => {
    listeners.delete(listener)
    if (listeners.size === 0) {
      teardown?.()
      teardown = undefined
    }
  }
}

export function setThemePreference(next: ThemePreference): void {
  try {
    window.localStorage.setItem(THEME_STORAGE_KEY, next)
  } catch {
    // Storage can be unavailable (private mode); the choice still applies for this visit.
  }
  current = next
  emit()
}

/** Current theme preference plus a setter that persists it and updates the document. */
export function useTheme(): [ThemePreference, (next: ThemePreference) => void] {
  const preference = useSyncExternalStore(
    subscribe,
    () => current,
    () => 'system' as const,
  )
  return [preference, setThemePreference]
}
