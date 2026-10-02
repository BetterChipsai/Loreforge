import { describe, expect, it } from 'vitest'

import {
  clampPixel,
  imageBounds,
  tileOptions,
  toLatLng,
  toLeafletZoom,
  toPixel,
  toRelativeZoom,
  zoomRange,
} from './mapCoords'

// A 5000 × 300 map: tiled, native zoom 5 (256 · 2^5 ≥ 5000).
const space = { width: 5000, height: 300, nativeZoom: 5 }

describe('map coordinates', () => {
  it('puts the origin at the top-left and y downwards', () => {
    expect(toLatLng(space, 0, 0)).toEqual([-0, 0])
    expect(toLatLng(space, 64, 32)).toEqual([-1, 2])
    expect(toLatLng(space, 5000, 300)).toEqual([-300 / 32, 5000 / 32])
  })

  it('converts back and forth without loss', () => {
    for (const [x, y] of [
      [0, 0],
      [123.5, 77.25],
      [5000, 300],
    ] as const) {
      const [lat, lng] = toLatLng(space, x, y)
      expect(toPixel(space, lat, lng)).toEqual({ x, y })
    }
  })

  it('bounds the whole image', () => {
    expect(imageBounds(space)).toEqual([
      [-300 / 32, 0],
      [0, 5000 / 32],
    ])
  })

  it('keeps points on the image', () => {
    expect(clampPixel(space, -5, 400)).toEqual({ x: 0, y: 300 })
    expect(clampPixel(space, 10, 10)).toEqual({ x: 10, y: 10 })
  })

  it('converts zooms relative to the native size', () => {
    expect(toLeafletZoom(space, -1)).toBe(4)
    expect(toRelativeZoom(space, 7)).toBe(2)
    expect(zoomRange(space)).toEqual({ min: -2, max: 7 })
  })

  it('tiles the base image as a plain pyramid', () => {
    const options = tileOptions(space, space)
    expect(options.tileSize).toEqual({ x: 256, y: 256 })
    expect(options.zoomOffset).toBe(0)
    expect(options.minNativeZoom).toBe(-0)
    expect(options.maxNativeZoom).toBe(5)
  })

  it('shows tiles wherever the map can zoom, below zoom 0 too', () => {
    const options = tileOptions(space, space)
    expect(options.minZoom).toBe(zoomRange(space).min)
    expect(options.minZoom).toBeLessThan(0)
    expect(options.maxZoom).toBe(zoomRange(space).max)
  })

  it('stretches a layer of another aspect ratio to the same bounds', () => {
    const options = tileOptions(space, { width: 4800, height: 600, nativeZoom: 5 })
    expect(options.tileSize.x).toBeCloseTo((256 * 5000) / 4800)
    expect(options.tileSize.y).toBeCloseTo(128)
    expect(options.bounds).toEqual(imageBounds(space))
  })
})

/** The server's pyramid (crates/domain/src/maps/tiles.rs): native zoom and level sizes. */
function nativeZoom(width: number, height: number): number {
  let zoom = 0
  while (256 * 2 ** zoom < Math.max(width, height)) zoom += 1
  return zoom
}

function image(width: number, height: number) {
  return { width, height, nativeZoom: nativeZoom(width, height) }
}

function levelSize(layer: { width: number; height: number; nativeZoom: number }, zoom: number) {
  const scale = 2 ** Math.max(layer.nativeZoom - zoom, 0)
  return { width: Math.ceil(layer.width / scale), height: Math.ceil(layer.height / scale) }
}

/**
 * What Leaflet's `TileLayer` fetches at map zoom `z` (GridLayer `_setView` and `_clampZoom`,
 * TileLayer `_getZoomForUrl`): the tile zoom, the zoom in the URL and the tiles that cover the
 * base's bounds (`_isValidTile` with the `bounds` option).
 */
function fetched(base: { width: number; height: number; nativeZoom: number }, layer: typeof base, z: number) {
  const options = tileOptions(base, layer)
  const tileZoom = Math.min(Math.max(Math.round(z), options.minNativeZoom), options.maxNativeZoom)
  const shown = {
    width: base.width * 2 ** (tileZoom - base.nativeZoom),
    height: base.height * 2 ** (tileZoom - base.nativeZoom),
  }
  const columns = Math.ceil(shown.width / options.tileSize.x)
  const rows = Math.ceil(shown.height / options.tileSize.y)
  return { urlZoom: tileZoom + options.zoomOffset, columns, rows, tiles: columns * rows }
}

describe('layers of another size', () => {
  it('fetch the level the screen shows, not twice as much (a 10000² floor on a 5000² map)', () => {
    const base = image(5000, 5000)
    const floor = image(10000, 10000)
    // At map zoom 3 the map is 1250 px wide: the floor's level 3 is 1250 px, 5 × 5 tiles.
    expect(fetched(base, floor, 3)).toEqual({ urlZoom: 3, columns: 5, rows: 5, tiles: 25 })
    expect(levelSize(floor, 3).width).toBe(1250)
  })

  it('fetch a few tiles for a large floor on a small map, not the whole pyramid', () => {
    // A 1024² base fitted at map zoom 2 (1024 px): the floor's level 3 (1280 px) suffices.
    const base = image(1024, 1024)
    const floor = image(10240, 10240)
    expect(fetched(base, floor, 2)).toEqual({ urlZoom: 3, columns: 5, rows: 5, tiles: 25 })
  })

  it('use the sharpest level a smaller layer has', () => {
    // A 5000² overlay on a 10000² map at map zoom 4 (2500 px): its level 4 is 2500 px.
    const base = image(10000, 10000)
    const overlay = image(5000, 5000)
    expect(fetched(base, overlay, 4).urlZoom).toBe(4)
    expect(levelSize(overlay, 4).width).toBe(2500)
    // Past its native size it is scaled up from its native level.
    expect(fetched(base, overlay, 6).urlZoom).toBe(overlay.nativeZoom)
  })

  it.each([
    [5000, 300, 5000, 300],
    [5000, 300, 2500, 150],
    [5000, 300, 4800, 290],
    [5000, 5000, 10000, 10000],
    [1024, 1024, 10240, 10240],
    [10000, 10000, 5000, 5000],
    [3000, 2000, 6000, 4000],
    [6000, 4000, 4500, 3000],
    [4200, 40, 4200, 40],
    [2000, 1000, 9000, 4500],
    [9000, 4500, 1300, 650],
  ])('match the screen at every zoom: a %i × %i map with a %i × %i layer', (bw, bh, lw, lh) => {
    const base = image(bw, bh)
    const layer = image(lw, lh)
    const { min, max } = zoomRange(base)
    for (let z = Math.ceil(min); z <= max; z += 1) {
      const result = fetched(base, layer, z)
      // Only levels the server has, and exactly its tiles (tiles.rs `grid`).
      expect(result.urlZoom).toBeGreaterThanOrEqual(0)
      expect(result.urlZoom).toBeLessThanOrEqual(layer.nativeZoom)
      const level = levelSize(layer, result.urlZoom)
      expect(result.columns, `zoom ${z}`).toBe(Math.ceil(level.width / 256))
      expect(result.rows, `zoom ${z}`).toBe(Math.ceil(level.height / 256))
      // Between the layer's own levels, the one fetched is within √2 of the size on screen.
      const onScreen = bw * 2 ** (z - base.nativeZoom)
      if (result.urlZoom > 0 && result.urlZoom < layer.nativeZoom) {
        const ratio = level.width / onScreen
        expect(ratio, `zoom ${z}`).toBeGreaterThan(Math.SQRT1_2 * 0.99)
        expect(ratio, `zoom ${z}`).toBeLessThan(Math.SQRT2 * 1.01)
      }
    }
  })
})
