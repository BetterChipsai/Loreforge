import { describe, expect, it } from 'vitest'

import { scopeFor } from '@/api/viewer'
import { withSecretAudience } from '@/components/page/reveal'

import { ALL_PLAYERS, DM_ONLY, intersectAudience, playersAudience, sameAudience } from './audience'
import { randomId } from './uuid'

const A = 'a0000000-0000-7000-8000-000000000001'
const B = 'b0000000-0000-7000-8000-000000000002'

describe('audiences', () => {
  it('normalize an empty player list to DM-only, like the server', () => {
    expect(playersAudience([])).toEqual(DM_ONLY)
    expect(playersAudience([B, A, A])).toEqual({ kind: 'players', players: [A, B] })
  })

  it('intersect the way the server does (INV-3)', () => {
    expect(intersectAudience(ALL_PLAYERS, playersAudience([A]))).toEqual(playersAudience([A]))
    expect(intersectAudience(DM_ONLY, ALL_PLAYERS)).toEqual(DM_ONLY)
    expect(intersectAudience(playersAudience([A, B]), playersAudience([B]))).toEqual(playersAudience([B]))
    expect(intersectAudience(playersAudience([A]), playersAudience([B]))).toEqual(DM_ONLY)
  })

  it('compare player lists regardless of order', () => {
    expect(sameAudience({ kind: 'players', players: [A, B] }, { kind: 'players', players: [B, A] })).toBe(
      true,
    )
    expect(sameAudience(ALL_PLAYERS, DM_ONLY)).toBe(false)
  })
})

describe('viewer scope', () => {
  it('keys content by the effective viewer and sends X-View-As only for DMs', () => {
    const dm = { id: 'dm', role: 'dm' as const }
    const player = { id: A, role: 'player' as const }
    expect(scopeFor(dm, null)).toMatchObject({ key: 'dm', headers: {}, isDm: true })
    expect(scopeFor(dm, B)).toMatchObject({ key: `as:${B}`, headers: { 'X-View-As': B }, isDm: false })
    // A player with a stale choice in storage never sends the header.
    expect(scopeFor(player, B)).toMatchObject({ key: A, headers: {}, isDm: false })
  })
})

describe('reveal', () => {
  it('changes only the chosen secret block', () => {
    const doc = {
      type: 'doc',
      content: [
        { type: 'secretBlock', attrs: { id: 'one', audience: DM_ONLY, label: null }, content: [] },
        { type: 'secretBlock', attrs: { id: 'two', audience: DM_ONLY, label: null }, content: [] },
      ],
    }
    const revealed = withSecretAudience(doc, 'two', ALL_PLAYERS)
    expect(revealed.content?.[0]?.attrs?.audience).toEqual(DM_ONLY)
    expect(revealed.content?.[1]?.attrs?.audience).toEqual(ALL_PLAYERS)
  })
})

describe('randomId', () => {
  it('produces RFC 4122 v4 ids even without crypto.randomUUID', () => {
    const original = crypto.randomUUID.bind(crypto)
    Object.defineProperty(crypto, 'randomUUID', { value: undefined, configurable: true })
    try {
      expect(randomId()).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/)
    } finally {
      Object.defineProperty(crypto, 'randomUUID', { value: original, configurable: true })
    }
  })
})
