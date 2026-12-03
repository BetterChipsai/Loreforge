import { afterEach, describe, expect, it, vi } from 'vitest'

import { goToClient, isClientRedirect } from './externalNavigation'

describe('goToClient', () => {
  const replace = vi.fn()
  afterEach(() => replace.mockReset())
  const go = (url: string) => {
    vi.stubGlobal('location', { ...window.location, replace })
    try {
      return goToClient(url)
    } finally {
      vi.unstubAllGlobals()
    }
  }

  it('goes to https and loopback http addresses', () => {
    for (const url of [
      'https://claude.ai/api/mcp/auth_callback?code=lfc_x&state=s',
      'http://127.0.0.1:5555/callback?code=x',
      'http://localhost:3000/cb',
      'http://[::1]:3000/cb',
    ]) {
      expect(go(url), url).toBe(true)
      expect(replace).toHaveBeenLastCalledWith(url)
    }
  })

  it('refuses anything else', () => {
    for (const url of [
      'javascript:alert(1)',
      'data:text/html,hi',
      'http://evil.example/cb',
      'https://user:pw@claude.ai/cb',
      'https://user@claude.ai/cb',
      '/relative',
      'not a url',
      'file:///etc/passwd',
    ]) {
      expect(go(url), url).toBe(false)
      expect(isClientRedirect(url), url).toBe(false)
    }
    expect(replace).not.toHaveBeenCalled()
  })
})
