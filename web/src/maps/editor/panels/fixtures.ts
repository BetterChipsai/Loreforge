import type { Audience } from '@/api/content'
import type { AreaView, LayerView, MapDm, MapView, PinGroupView, PinView } from '@/api/maps'

/**
 * Maps as a DM's editor gets them, for the panels' tests: plain data, no test framework, so the
 * tests can share it.
 */

const DM: Audience = { kind: 'dm' }
const ALL: Audience = { kind: 'allPlayers' }

export function dmMap(fields: Partial<MapView> = {}, dm: Partial<MapDm> = {}): MapView {
  return {
    id: 'm1',
    universe: { id: 'u1', name: 'The Realm' },
    title: 'Map of the Vale',
    image: { id: 'img1', width: 2000, height: 1000, format: 'png', nativeZoom: 3, tiled: false },
    ...fields,
    dm: {
      audience: DM,
      effectiveAudience: DM,
      universeAudience: ALL,
      createdAt: '2026-09-01T00:00:00Z',
      updatedAt: '2026-09-01T00:00:00Z',
      secretBlocks: [],
      mentions: [],
      stillHidden: [],
      ...dm,
    },
  }
}

export function layer(
  id: string,
  kind: LayerView['kind'],
  name: string,
  fields: Partial<LayerView> = {},
  audience: Audience = DM,
): LayerView {
  return {
    id,
    kind,
    name,
    defaultOn: false,
    opacity: 1,
    ...fields,
    dm: { audience, effectiveAudience: audience, ...fields.dm },
  }
}

export function group(
  id: string,
  name: string,
  fields: Partial<PinGroupView> = {},
  audience: Audience = DM,
): PinGroupView {
  return {
    id,
    name,
    color: 'ink',
    icon: 'mapPin',
    defaultOn: true,
    ...fields,
    dm: { audience, effectiveAudience: audience, ...fields.dm },
  }
}

export function pin(id: string, label: string, fields: Partial<PinView> = {}): PinView {
  return { id, x: 10, y: 10, label, showLabel: true, ...fields }
}

export function area(id: string, label: string, fields: Partial<AreaView> = {}): AreaView {
  return {
    id,
    shape: { kind: 'rectangle', x: 10, y: 10, width: 20, height: 20 },
    label,
    showLabel: true,
    ...fields,
  }
}
