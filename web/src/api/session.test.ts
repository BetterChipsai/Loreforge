import { QueryClient } from '@tanstack/react-query'
import { describe, expect, it, vi } from 'vitest'

import { setCurrentUniverse } from '@/lib/currentUniverse'

import { endSession, readFragmentToken } from './session'

const { forgetRagTab } = vi.hoisted(() => ({ forgetRagTab: vi.fn() }))
vi.mock('@rag-module', () => ({ forgetRagTab }))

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

describe('endSession', () => {
  it('forgets the remembered universe, so the next account on this browser never sees its id', () => {
    setCurrentUniverse('0191f0e0-0000-7000-8000-00000000d00d')
    expect(localStorage.getItem('loreforge.universe')).toBe('0191f0e0-0000-7000-8000-00000000d00d')
    endSession(new QueryClient())
    expect(localStorage.getItem('loreforge.universe')).toBeNull()
  })

  it('has an optional module forget what it remembered in this tab', () => {
    forgetRagTab.mockClear()
    endSession(new QueryClient())
    expect(forgetRagTab).toHaveBeenCalledTimes(1)
  })
})
