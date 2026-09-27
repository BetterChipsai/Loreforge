import { describe, expect, it } from 'vitest'

import openapi from '@/api/openapi.json'
import en from '@/i18n/locales/en/common.json'

describe('error messages', () => {
  it('cover every error code the server can send', () => {
    // The server publishes its complete list of codes on ErrorBody.code (tests/error_codes.rs).
    const codes: string[] = openapi.components.schemas.ErrorBody.properties.code.enum
    expect(codes.length).toBeGreaterThan(10)
    const missing = codes.filter((code) => !Object.hasOwn(en.errors, code))
    expect(missing).toEqual([])
  })

  it('cover the client-side failures', () => {
    expect(en.errors).toHaveProperty('network')
    expect(en.errors).toHaveProperty('unknown')
  })
})
