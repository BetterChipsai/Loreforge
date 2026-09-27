import { describe, expect, it } from 'vitest'

import { safeRedirect } from './redirect'

describe('safeRedirect', () => {
  it('keeps in-app paths', () => {
    expect(safeRedirect('/account')).toBe('/account')
    expect(safeRedirect('/p/123/the-tower?x=1#y')).toBe('/p/123/the-tower?x=1#y')
  })

  it('refuses anything that could leave the app', () => {
    for (const target of [
      undefined,
      '',
      'https://evil.example',
      '//evil.example',
      '/\\evil.example',
      'account',
    ]) {
      expect(safeRedirect(target)).toBe('/')
    }
  })
})
