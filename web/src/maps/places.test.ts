import { describe, expect, it } from 'vitest'

import type { Audience } from '@/api/content'

import { isSealed, parsePlaceKey, placeKey, refKey } from './places'
import { area, pin } from './viewer/fixtures'

const DM: Audience = { kind: 'dm' }
const ALL: Audience = { kind: 'allPlayers' }
const MIRA: Audience = { kind: 'players', players: ['mira'] }

describe('place keys (ADR-135)', () => {
  it('tell pins and areas apart, even with the same id', () => {
    expect(placeKey('pin', 'abc')).toBe('pin:abc')
    expect(placeKey('area', 'abc')).toBe('area:abc')
    expect(placeKey('pin', 'abc')).not.toBe(placeKey('area', 'abc'))
  })

  it('read back what they hold, and nothing else', () => {
    expect(parsePlaceKey('pin:abc')).toEqual({ kind: 'pin', id: 'abc' })
    expect(parsePlaceKey('area:0190-ab:cd')).toEqual({ kind: 'area', id: '0190-ab:cd' })
    expect(parsePlaceKey('layer:abc')).toBeNull()
    expect(parsePlaceKey('pin:')).toBeNull()
    expect(parsePlaceKey('abc')).toBeNull()
    expect(parsePlaceKey('')).toBeNull()
  })

  it('key a pin or an area by its kind', () => {
    expect(refKey({ kind: 'pin', pin: pin({ id: 'p', label: 'P' }) })).toBe('pin:p')
    expect(refKey({ kind: 'area', area: area({ id: 'a', label: 'A' }) })).toBe('area:a')
  })
})

describe('the seal', () => {
  it('marks pins and areas not every player can see, in DM views only', () => {
    const slot = (audience: Audience) => ({ audience, effectiveAudience: audience })
    expect(isSealed(area({ id: 'a', label: 'A', dm: slot(DM) }))).toBe(true)
    expect(isSealed(area({ id: 'a', label: 'A', dm: slot(ALL) }))).toBe(false)
    expect(isSealed(pin({ id: 'p', label: 'P', dm: slot(MIRA) }))).toBe(true)
    // A player's view (or a DM's view as a player) has no DM block.
    expect(isSealed(area({ id: 'a', label: 'A' }))).toBe(false)
    expect(isSealed(area({ id: 'a', label: 'A', dm: null }))).toBe(false)
  })
})
