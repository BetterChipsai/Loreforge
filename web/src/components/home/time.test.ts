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
    expect(relativeTime(ago(3 * 24 * 60 * MINUTE), NOW, 'en')).toBe('3 days ago')
  })

  it('counts days by the calendar once a day has passed', () => {
    // Local times, so this holds in any time zone, in a week with no daylight saving change.
    const mondayMorning = new Date(2026, 10, 16, 8, 0).getTime()
    const at = (day: number, hour: number, minute = 0) => new Date(2026, 10, day, hour, minute).toISOString()

    expect(relativeTime(at(15, 20), mondayMorning, 'en')).toBe('12 hours ago')
    expect(relativeTime(at(15, 8), mondayMorning, 'en')).toBe('yesterday')
    expect(relativeTime(at(15, 0, 30), mondayMorning, 'en')).toBe('yesterday')
    // Saturday morning is two days back on Monday morning, though only 46 hours have passed.
    expect(relativeTime(at(14, 10), mondayMorning, 'en')).toBe('2 days ago')
    expect(relativeTime(at(10, 7), mondayMorning, 'en')).toBe('6 days ago')
    // Seven calendar days back is a week, though not quite seven days have passed.
    expect(relativeTime(at(9, 20), mondayMorning, 'en')).toBe('Nov 9, 2026')
  })

  it('shows a plain date once it is a week old', () => {
    expect(relativeTime('2026-09-24T09:30:00Z', NOW, 'en')).toBe('Sep 24, 2026')
  })

  it('reads a time ahead of this clock as "now"', () => {
    expect(relativeTime(ago(-10 * MINUTE), NOW, 'en')).toBe('now')
  })

  it('speaks the interface language', () => {
    expect(relativeTime(ago(5 * MINUTE), NOW, 'de')).toBe('vor 5 Minuten')
    const mondayMorning = new Date(2026, 10, 16, 8, 0).getTime()
    expect(relativeTime(new Date(2026, 10, 15, 6, 0).toISOString(), mondayMorning, 'de')).toBe('gestern')
    expect(relativeTime(new Date(2026, 10, 14, 10, 0).toISOString(), mondayMorning, 'de')).toBe('vorgestern')
  })
})
