import '@/i18n'

import { render, waitFor } from '@testing-library/react'
import type { Map as LeafletMap } from 'leaflet'
import { StrictMode, useEffect } from 'react'
import { useMap } from 'react-leaflet'
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest'

import type { LayerView, MapImage, MapView } from '@/api/maps'
import { testFloor, testMap } from '@/maps/editor/testing'

import { type MapFocus, MapCanvas } from './MapCanvas'

// Leaflet sizes the map from its container, which jsdom never lays out: give it a size.
const viewport = { width: 800, height: 600 }
beforeAll(() => {
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', {
    configurable: true,
    get: () => viewport.width,
  })
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', {
    configurable: true,
    get: () => viewport.height,
  })
})
afterAll(() => {
  // The stand-ins shadow jsdom's own (on Element.prototype).
  Reflect.deleteProperty(HTMLElement.prototype, 'clientWidth')
  Reflect.deleteProperty(HTMLElement.prototype, 'clientHeight')
})
beforeEach(() => {
  viewport.width = 800
  viewport.height = 600
})

/** An image as the server describes it (tiles.rs: tiled above 4096 px, native zoom from the longer side). */
function image(id: string, width: number, height: number): MapImage {
  let nativeZoom = 0
  while (256 * 2 ** nativeZoom < Math.max(width, height)) nativeZoom += 1
  return { id, width, height, format: 'png', nativeZoom, tiled: Math.max(width, height) > 4096 }
}

function overlay(id: string, picture: MapImage, extra: Partial<LayerView> = {}): LayerView {
  return testFloor(id, { kind: 'overlay', image: picture, ...extra })
}

function canvas(map: MapView, floorId: string | null, overlayIds: string[], focus?: MapFocus) {
  return (
    <MapCanvas
      map={map}
      floorId={floorId}
      overlayIds={new Set(overlayIds)}
      focus={focus ?? null}
      label="The Vale"
    >
      <Capture />
    </MapCanvas>
  )
}

/** The Leaflet map the canvas made, for tests that check its view. */
const made: { leaflet: LeafletMap | null } = { leaflet: null }
function Capture() {
  const leaflet = useMap()
  useEffect(() => {
    made.leaflet = leaflet
  }, [leaflet])
  return null
}

/** What draws an image: its `<img>` when served whole, else the tile layer's container. */
function drawn(root: HTMLElement, imageId: string): HTMLElement {
  const whole = root.querySelector<HTMLElement>(`img[src="/api/v1/map-images/${imageId}/image"]`)
  if (whole) return whole
  const tile = root.querySelector(`img[src^="/api/v1/map-images/${imageId}/tiles/"]`)
  const layer = tile?.closest<HTMLElement>('.leaflet-layer')
  if (!layer) throw new Error(`${imageId} isn’t drawn`)
  return layer
}

/** Whether `upper` is drawn over `lower`: siblings in one pane, a higher z-index. */
function isOver(root: HTMLElement, upper: string, lower: string): boolean {
  const top = drawn(root, upper)
  const bottom = drawn(root, lower)
  return top.parentElement === bottom.parentElement && Number(top.style.zIndex) > Number(bottom.style.zIndex)
}

function tilesOf(root: HTMLElement, imageId: string): string[] {
  const prefix = `/api/v1/map-images/${imageId}/tiles/`
  return [...root.querySelectorAll(`img[src^="${prefix}"]`)].map((tile) =>
    (tile.getAttribute('src') ?? '').slice(prefix.length),
  )
}

describe('MapCanvas stacking', () => {
  it('draws a tiled overlay over a base image served whole', () => {
    const map = testMap({
      image: image('base', 3000, 2000),
      layers: [overlay('borders', image('borders-image', 6000, 4000))],
    })
    const { container } = render(canvas(map, null, ['borders']))
    expect(tilesOf(container, 'borders-image').length).toBeGreaterThan(0)
    expect(isOver(container, 'borders-image', 'base')).toBe(true)
  })

  it('keeps the overlays over the floor after switching floors', () => {
    const map = testMap({
      image: image('base', 2000, 1000),
      layers: [
        testFloor('cellar', { image: image('cellar-image', 2000, 1000) }),
        overlay('traps', image('traps-image', 2000, 1000)),
        testFloor('vault', { image: image('vault-image', 6000, 3000) }),
      ],
    })
    const { container, rerender } = render(canvas(map, null, ['traps']))
    expect(isOver(container, 'traps-image', 'base')).toBe(true)
    rerender(canvas(map, 'cellar', ['traps']))
    expect(isOver(container, 'traps-image', 'cellar-image')).toBe(true)
    rerender(canvas(map, 'vault', ['traps']))
    expect(isOver(container, 'traps-image', 'vault-image')).toBe(true)
  })

  it('stacks overlays in their order, however they were switched on', () => {
    const map = testMap({
      image: image('base', 2000, 1000),
      layers: [
        overlay('roads', image('roads-image', 2000, 1000)),
        overlay('borders', image('borders-image', 8000, 4000)),
        overlay('labels', image('labels-image', 2000, 1000)),
      ],
    })
    const { container, rerender } = render(canvas(map, null, ['borders', 'labels']))
    rerender(canvas(map, null, ['roads', 'borders', 'labels']))
    expect(isOver(container, 'borders-image', 'roads-image')).toBe(true)
    expect(isOver(container, 'labels-image', 'borders-image')).toBe(true)
    expect(isOver(container, 'roads-image', 'base')).toBe(true)
  })
})

describe('MapCanvas tiles', () => {
  it('fetches the level a large floor needs on a small map, not its whole pyramid', () => {
    // The whole 1024 px map fits the window at its native zoom (map zoom 2).
    viewport.width = 2000
    viewport.height = 2000
    const map = testMap({
      image: image('base', 1024, 1024),
      layers: [testFloor('deep', { image: image('deep-image', 10240, 10240) })],
    })
    const { container } = render(canvas(map, 'deep', [], { x: 512, y: 512, zoom: 0 }))
    const tiles = tilesOf(container, 'deep-image')
    // Its level 3 is 1280 px: 5 × 5 tiles (not level 6's 40 × 40).
    expect(new Set(tiles.map((tile) => tile.split('/')[0]))).toEqual(new Set(['3']))
    expect(tiles).toHaveLength(25)
  })

  it('keeps showing a tiled image when zoomed out below zoom 0', () => {
    const map = testMap({ image: image('base', 5000, 5000) })
    // Native zoom 5: six steps out is map zoom −1, which the map allows.
    const { container } = render(canvas(map, null, [], { x: 2500, y: 2500, zoom: -6 }))
    expect(tilesOf(container, 'base')).toEqual(['0/0/0'])
  })
})

describe('MapCanvas panes', () => {
  it('adds the area label and handle panes once, each at its place in the stack', () => {
    const map = testMap({
      image: image('base', 2000, 1000),
      layers: [testFloor('cellar', { image: image('cellar-image', 2000, 1000) })],
    })
    const { container, rerender } = render(<StrictMode>{canvas(map, null, [])}</StrictMode>)
    rerender(<StrictMode>{canvas(map, 'cellar', [])}</StrictMode>)
    rerender(<StrictMode>{canvas(map, null, [])}</StrictMode>)
    const labels = container.querySelectorAll<HTMLElement>('.leaflet-lfAreaLabels-pane')
    const handles = container.querySelectorAll<HTMLElement>('.leaflet-lfHandles-pane')
    expect(labels).toHaveLength(1)
    expect(handles).toHaveLength(1)
    // Set on the panes themselves (CSSOM), so style sheet order can't undo it: above the overlay
    // pane (400, the areas) and below the marker pane (600, the pins); the handles above both.
    expect(labels[0]?.style.zIndex).toBe('550')
    expect(handles[0]?.style.zIndex).toBe('640')
    // In the document the chips come before the pins, so the keyboard reaches areas first.
    const markers = container.querySelector('.leaflet-marker-pane')
    if (!markers || !labels[0] || !handles[0]) throw new Error('missing a pane')
    expect(labels[0].compareDocumentPosition(markers) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(handles[0].compareDocumentPosition(markers) & Node.DOCUMENT_POSITION_PRECEDING).toBeTruthy()
  })
})

describe('MapCanvas focus', () => {
  it('fits a box, never zooming in past the native size', () => {
    // 2000 × 1000, native zoom 3; the window is 800 × 600.
    const map = testMap({ image: image('base', 2000, 1000) })
    render(canvas(map, null, [], { box: { minX: 400, minY: 200, maxX: 1600, maxY: 800 } }))
    const leaflet = made.leaflet
    if (!leaflet) throw new Error('no map')
    // 1200 px wide plus padding doesn't fit at zoom 3; half the size does.
    expect(leaflet.getZoom()).toBe(2)
    const centre = leaflet.getCenter()
    expect(centre.lng * 8).toBeCloseTo(1000)
    expect(-centre.lat * 8).toBeCloseTo(500)

    render(canvas(map, null, [], { box: { minX: 990, minY: 490, maxX: 1010, maxY: 510 } }))
    expect(made.leaflet?.getZoom()).toBe(3)
  })

  it('fits again for another box, never for the same one or a floor switch', async () => {
    const map = testMap({
      image: image('base', 2000, 1000),
      layers: [testFloor('cellar', { image: image('cellar-image', 2000, 1000) })],
    })
    const box = { minX: 400, minY: 200, maxX: 1600, maxY: 800 }
    const { rerender } = render(canvas(map, null, [], { box }))
    const leaflet = made.leaflet
    if (!leaflet) throw new Error('no map')
    // The reader moves the map.
    leaflet.setView([-40, 60], 3, { animate: false })
    const view = () => ({ zoom: leaflet.getZoom(), centre: leaflet.getCenter() })
    const moved = view()
    // A refetch hands back an equal box; a floor switch keeps it.
    rerender(canvas(map, null, [], { box: { ...box } }))
    expect(view()).toEqual(moved)
    rerender(canvas(map, 'cellar', [], { box: { ...box } }))
    expect(view()).toEqual(moved)
    // Another area's deep link on the same map: Leaflet pans there (animated, at the same zoom).
    rerender(canvas(map, 'cellar', [], { box: { minX: 990, minY: 490, maxX: 1010, maxY: 510 } }))
    await waitFor(() => expect(leaflet.getCenter().lng * 8).toBeCloseTo(1000))
    expect(-leaflet.getCenter().lat * 8).toBeCloseTo(500)
    expect(leaflet.getZoom()).toBe(3)
  })
})
