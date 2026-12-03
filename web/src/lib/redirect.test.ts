import { describe, expect, it } from 'vitest'

import { safeRedirect } from './redirect'

describe('safeRedirect', () => {
  it('keeps in-app paths', () => {
    expect(safeRedirect('/account')).toBe('/account')
    expect(safeRedirect('/p/123/the-tower?x=1#y')).toBe('/p/123/the-tower?x=1#y')
  })

  it('keeps a long authorize query intact', () => {
    const target = `/oauth/authorize?client_id=${'a'.repeat(36)}&redirect_uri=${encodeURIComponent('http://127.0.0.1:5555/callback')}&state=${'s'.repeat(400)}&code_challenge=${'c'.repeat(43)}&code_challenge_method=S256&resource=${encodeURIComponent('https://wiki.example/mcp')}`
    expect(target.length).toBeGreaterThan(600)
    expect(safeRedirect(target)).toBe(target)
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
