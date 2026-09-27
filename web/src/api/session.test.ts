import { describe, expect, it } from 'vitest'

import { readFragmentToken } from './session'

const token = 'Q2hhbmdlIG1lIHRvIGEgcmVhbCB0b2tlbiBwbGVhc2Uu_-0'

describe('readFragmentToken', () => {
  it('reads the token from a setup, invite or reset link', () => {
    expect(readFragmentToken(`#token=${token}`)).toBe(token)
    expect(readFragmentToken(`#other=1&token=${token}`)).toBe(token)
  })

  it('ignores addresses without a token', () => {
    expect(readFragmentToken('')).toBeNull()
    expect(readFragmentToken('#')).toBeNull()
    expect(readFragmentToken('#tokens=abc')).toBeNull()
    expect(readFragmentToken('#mytoken=abc')).toBeNull()
  })

  it('stops at characters a token never contains', () => {
    expect(readFragmentToken('#token=abc<script>')).toBe('abc')
    expect(readFragmentToken('#token=')).toBeNull()
  })
})
