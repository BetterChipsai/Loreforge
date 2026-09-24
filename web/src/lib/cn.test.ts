import { describe, expect, it } from 'vitest'

import { cn } from './cn'

describe('cn', () => {
  it('keeps the custom reading size next to a text colour', () => {
    expect(cn('text-read', 'text-muted')).toBe('text-read text-muted')
  })

  it('still resolves real conflicts', () => {
    expect(cn('text-sm', 'text-read')).toBe('text-read')
    expect(cn('px-2', 'px-4')).toBe('px-4')
  })
})
