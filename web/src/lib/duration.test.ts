import { describe, expect, it } from 'vitest'

import { formatDuration } from './duration'

describe('formatDuration', () => {
  it.each([
    [0, '0 sec'],
    [38_400, '38 sec'],
    [59_600, '1 min'],
    [4 * 60_000, '4 min'],
    [59.6 * 60_000, '1 hr'],
    [60 * 60_000, '1 hr'],
    [(3 * 60 + 12) * 60_000, '3 hr 12 min'],
  ])('%d ms is %s', (ms, text) => {
    expect(formatDuration(ms, 'en')).toBe(text)
  })

  it('follows the language', () => {
    expect(formatDuration((3 * 60 + 12) * 60_000, 'de')).toBe('3 Std. 12 Min.')
  })
})
