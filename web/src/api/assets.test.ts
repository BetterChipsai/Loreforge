import { describe, expect, it } from 'vitest'

import { assetUrl, isImageFile } from './assets'

// The upload itself (a multipart form; openapi-fetch leaves its Content-Type to the browser) is
// covered end to end by e2e/assets.spec.ts.
describe('asset files', () => {
  it('serve the display size unless asked for the thumbnail', () => {
    expect(assetUrl('a')).toBe('/api/v1/assets/a/display')
    expect(assetUrl('a', 'thumb')).toBe('/api/v1/assets/a/thumb')
  })

  it('accept the four formats the server takes, and no SVG', () => {
    expect(isImageFile(new File([], 'a.webp', { type: 'image/webp' }))).toBe(true)
    expect(isImageFile(new File([], 'a.gif', { type: 'image/gif' }))).toBe(true)
    expect(isImageFile(new File([], 'a.svg', { type: 'image/svg+xml' }))).toBe(false)
  })
})
