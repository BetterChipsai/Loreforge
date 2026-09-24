import { describe, expect, it } from 'vitest'

import { readCspNonce } from './nonce'

function docWith(content: string | null): Document {
  const doc = document.implementation.createHTMLDocument('t')
  if (content !== null) {
    const meta = doc.createElement('meta')
    meta.name = 'csp-nonce'
    meta.content = content
    doc.head.append(meta)
  }
  return doc
}

describe('readCspNonce', () => {
  it('returns the nonce written by the server', () => {
    expect(readCspNonce(docWith('abc123'))).toBe('abc123')
  })

  it('ignores the unreplaced placeholder and a missing tag', () => {
    expect(readCspNonce(docWith('__LOREFORGE_NONCE__'))).toBeUndefined()
    expect(readCspNonce(docWith(null))).toBeUndefined()
  })
})
