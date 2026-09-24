import { afterEach, describe, expect, it } from 'vitest'

import { readThemePreference, resolveTheme, THEME_STORAGE_KEY } from './theme'

describe('theme', () => {
  afterEach(() => window.localStorage.clear())

  it('resolves the system preference', () => {
    expect(resolveTheme('system', true)).toBe('dark')
    expect(resolveTheme('system', false)).toBe('light')
    expect(resolveTheme('light', true)).toBe('light')
    expect(resolveTheme('dark', false)).toBe('dark')
  })

  it('falls back to system for missing or unknown stored values', () => {
    expect(readThemePreference()).toBe('system')
    window.localStorage.setItem(THEME_STORAGE_KEY, 'sepia')
    expect(readThemePreference()).toBe('system')
    window.localStorage.setItem(THEME_STORAGE_KEY, 'dark')
    expect(readThemePreference()).toBe('dark')
  })
})
