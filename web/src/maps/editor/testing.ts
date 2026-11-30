import type { Audience } from '@/api/content'
import type { AreaView, LayerView, MapView, PinGroupView, PinView } from '@/api/maps'
import type { User } from '@/api/users'
import type { ViewerScope } from '@/api/viewer'

/** Test data for the map editor's tests: maps, pins, areas and players as the DM gets them. */

export const DM: Audience = { kind: 'dm' }
export const ALL: Audience = { kind: 'allPlayers' }

export const dmScope: ViewerScope = { key: 'dm', headers: {}, isDm: true, viewingAs: null }

export const players: User[] = [
  { id: 'mira', username: 'mira', displayName: 'Mira', role: 'player', active: true, createdAt: '' },
  { id: 'tobin', username: 'tobin', displayName: 'Tobin', role: 'player', active: true, createdAt: '' },
]

export const names = new Map(players.map((player) => [player.id, player.displayName]))

export function testPin(id: string, extra: Partial<PinView> = {}, audience: Audience = DM): PinView {
  return {
    id,
    x: 100,
    y: 50,
    label: id,
    showLabel: true,
    dm: { audience, effectiveAudience: audience },
    ...extra,
  }
}

/** An area: a 200 × 100 rectangle at (100, 100) unless given a shape. */
export function testArea(id: string, extra: Partial<AreaView> = {}, audience: Audience = DM): AreaView {
  return {
    id,
    shape: { kind: 'rectangle', x: 100, y: 100, width: 200, height: 100 },
    label: id,
    showLabel: true,
    dm: { audience, effectiveAudience: audience },
    ...extra,
  }
}

export function testGroup(id: string, extra: Partial<PinGroupView> = {}): PinGroupView {
  return {
    id,
    name: id,
    color: 'moss',
    icon: 'castle',
    defaultOn: true,
    dm: { audience: ALL, effectiveAudience: ALL },
    ...extra,
  }
}

export function testFloor(id: string, extra: Partial<LayerView> = {}): LayerView {
  return {
    id,
    kind: 'floor',
    name: id,
    defaultOn: false,
    opacity: 1,
    image: { id: `${id}-image`, width: 2000, height: 1000, format: 'png', nativeZoom: 3, tiled: false },
    dm: { audience: ALL, effectiveAudience: ALL },
    ...extra,
  }
}

export function testMap(extra: Partial<MapView> = {}): MapView {
  return {
    id: 'map',
    universe: { id: 'u', name: 'The Vale' },
    title: 'The Vale',
    image: { id: 'image', width: 2000, height: 1000, format: 'png', nativeZoom: 3, tiled: false },
    dm: {
      audience: ALL,
      effectiveAudience: ALL,
      universeAudience: ALL,
      createdAt: '2026-10-01T00:00:00Z',
      updatedAt: '2026-10-01T00:00:00Z',
      secretBlocks: [],
      mentions: [],
      stillHidden: [],
    },
    ...extra,
  }
}
