import type { LayerView, MapImage, MapView, PinGroupView, PinView } from '@/api/maps'

/** Test data for the map viewer: a two-floor keep with an overlay and two pin groups. */
export const image: MapImage = {
  id: 'img-base',
  width: 2000,
  height: 1000,
  format: 'png',
  nativeZoom: 3,
  tiled: false,
}

export function layer(overrides: Partial<LayerView> & Pick<LayerView, 'id' | 'kind' | 'name'>): LayerView {
  return {
    defaultOn: false,
    opacity: 1,
    image: { ...image, id: `img-${overrides.id}` },
    ...overrides,
  }
}

export function group(overrides: Partial<PinGroupView> & Pick<PinGroupView, 'id' | 'name'>): PinGroupView {
  return { color: 'moss', icon: 'house', defaultOn: true, ...overrides }
}

export function pin(overrides: Partial<PinView> & Pick<PinView, 'id' | 'label'>): PinView {
  return { x: 100, y: 200, showLabel: true, ...overrides }
}

/**
 * The keep: base "Grounds", floors "Cellar" (on by default) and "Attic" (no image yet), the
 * "Borders" overlay (on), "Old roads" (off) and "Fog" (on, but no image); groups "Towns" (on) and
 * "Rumours" (off). Pins on the base, on the cellar, ungrouped and in each group.
 */
export function keep(overrides: Partial<MapView> = {}): MapView {
  return {
    id: 'm1',
    universe: { id: 'u', name: 'The Vale' },
    title: 'Ravenhold keep',
    baseLabel: 'Grounds',
    image,
    depicts: { id: 'site-1', title: 'Ravenhold', slug: 'ravenhold', kind: 'site' },
    layers: [
      layer({ id: 'cellar', kind: 'floor', name: 'Cellar', defaultOn: true }),
      layer({ id: 'attic', kind: 'floor', name: 'Attic', defaultOn: true, image: null }),
      layer({ id: 'borders', kind: 'overlay', name: 'Borders', defaultOn: true, opacity: 0.5 }),
      layer({ id: 'roads', kind: 'overlay', name: 'Old roads' }),
      layer({ id: 'fog', kind: 'overlay', name: 'Fog', defaultOn: true, image: null }),
    ],
    groups: [
      group({ id: 'towns', name: 'Towns' }),
      group({ id: 'rumours', name: 'Rumours', defaultOn: false }),
    ],
    pins: [
      pin({ id: 'gate', label: 'Gate', groupId: 'towns' }),
      pin({ id: 'well', label: 'Well' }),
      pin({ id: 'crypt', label: 'Crypt', floorId: 'cellar', groupId: 'towns' }),
      pin({ id: 'whisper', label: 'Whispering wall', floorId: 'cellar', groupId: 'rumours', x: 640, y: 480 }),
      pin({ id: 'cask', label: 'Wine cask', floorId: 'cellar' }),
    ],
    ...overrides,
  }
}
