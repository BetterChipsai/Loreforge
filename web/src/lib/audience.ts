import type { Audience } from '@/api/content'

/** DM-only by default: publishing is explicit (INV-6). */
export const DM_ONLY: Audience = { kind: 'dm' }
export const ALL_PLAYERS: Audience = { kind: 'allPlayers' }

/** Builds a players audience; an empty list means DM-only, as on the server. */
export function playersAudience(ids: Iterable<string>): Audience {
  const players = [...new Set(ids)].sort()
  return players.length === 0 ? DM_ONLY : { kind: 'players', players }
}

export function sameAudience(a: Audience, b: Audience): boolean {
  if (a.kind !== b.kind) return false
  if (a.kind === 'players' && b.kind === 'players') {
    return (
      a.players.length === b.players.length &&
      [...a.players].sort().every((id, i) => id === [...b.players].sort()[i])
    )
  }
  return true
}

/**
 * The audience visible to both (INV-3). Mirrors the server's rule so the editor can show an
 * effective audience before saving; the server's value is authoritative.
 */
export function intersectAudience(a: Audience, b: Audience): Audience {
  if (a.kind === 'dm' || b.kind === 'dm') return DM_ONLY
  if (a.kind === 'allPlayers') return b
  if (b.kind === 'allPlayers') return a
  const other = new Set(b.players)
  return playersAudience(a.players.filter((id) => other.has(id)))
}

/** Players admitted, or `'all'`. DMs see everything regardless. */
export function playersOf(audience: Audience): string[] | 'all' {
  if (audience.kind === 'allPlayers') return 'all'
  if (audience.kind === 'players') return audience.players
  return []
}
