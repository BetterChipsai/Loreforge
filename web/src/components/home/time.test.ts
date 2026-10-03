import { describe, expect, it } from 'vitest'

import { relativeTime } from './time'

const NOW = Date.parse('2026-10-03T12:00:00Z')
const MINUTE = 60_000
const ago = (ms: number) => new Date(NOW - ms).toISOString()

describe('relativeTime', () => {
  it('says "now" for the last minute', () => {
    expect(relativeTime(ago(0), NOW, 'en')).toBe('now')
    expect(relativeTime(ago(59_000), NOW, 'en')).toBe('now')
  })

  it('counts minutes, then hours, then days, rounding down', () => {
    expect(relativeTime(ago(5 * MINUTE), NOW, 'en')).toBe('5 minutes ago')
    expect(relativeTime(ago(59 * MINUTE + 59_000), NOW, 'en')).toBe('59 minutes ago')
    expect(relativeTime(ago(3 * 60 * MINUTE + 10 * MINUTE), NOW, 'en')).toBe('3 hours ago')
    expect(relativeTime(ago(30 * 60 * MINUTE), NOW, 'en')).toBe('yesterday')
    expect(relativeTime(ago(3 * 24 * 60 * MINUTE), NOW, 'en')).toBe('3 days ago')
  })

  it('shows a plain date once it is a week old', () => {
    expect(relativeTime('2026-09-24T09:30:00Z', NOW, 'en')).toBe('Sep 24, 2026')
  })

  it('reads a time ahead of this clock as "now"', () => {
    expect(relativeTime(ago(-10 * MINUTE), NOW, 'en')).toBe('now')
  })

  it('speaks the interface language', () => {
    expect(relativeTime(ago(5 * MINUTE), NOW, 'de')).toBe('vor 5 Minuten')
    expect(relativeTime(ago(30 * 60 * MINUTE), NOW, 'de')).toBe('gestern')
  })
})
