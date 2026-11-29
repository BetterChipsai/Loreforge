import type { AreaShape, AreaView, LayerView, MapImage, MapView, PinGroupView, PinView } from '@/api/maps'

/** Test data for the map viewer: a two-floor keep with overlays, two groups, pins and areas. */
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

export const shapes = {
  polygon: (...points: [number, number][]): AreaShape => ({
    kind: 'polygon',
    points: points.map(([x, y]) => ({ x, y })),
  }),
  rectangle: (x: number, y: number, width: number, height: number): AreaShape => ({
    kind: 'rectangle',
    x,
    y,
    width,
    height,
  }),
  circle: (x: number, y: number, radius: number): AreaShape => ({ kind: 'circle', x, y, radius }),
}

/** An area: a 200 × 100 rectangle at (100, 100) unless given a shape. */
export function area(overrides: Partial<AreaView> & Pick<AreaView, 'id' | 'label'>): AreaView {
  return { shape: shapes.rectangle(100, 100, 200, 100), showLabel: true, ...overrides }
}

/**
 * The keep's areas, for tests that want them (`keep({ areas: keepAreas() })`): the "Old walls" on
 * the base image (ungrouped, a large polygon), the "Market square" in Towns (a rectangle), and the
 * "Haunted cellar" on the cellar in Rumours (a circle).
 */
export function keepAreas(): AreaView[] {
  return [
    area({
      id: 'walls',
      label: 'Old walls',
      shape: shapes.polygon([200, 100], [1800, 100], [1800, 900], [200, 900]),
    }),
    area({
      id: 'market',
      label: 'Market square',
      groupId: 'towns',
      shape: shapes.rectangle(600, 400, 300, 200),
    }),
    area({
      id: 'haunt',
      label: 'Haunted cellar',
      floorId: 'cellar',
      groupId: 'rumours',
      shape: shapes.circle(1200, 500, 100),
    }),
  ]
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
