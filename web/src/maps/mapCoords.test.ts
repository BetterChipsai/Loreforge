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

  it('stretches a layer of another size over the base image', () => {
    // A layer at half the size: its zoom 4 shows it at native size, which is map zoom 5.
    const layer = { width: 2500, height: 150, nativeZoom: 4 }
    const options = tileOptions(space, layer)
    expect(options.zoomOffset).toBe(-1)
    expect(options.tileSize).toEqual({ x: 512, y: 512 })
    expect(options.maxNativeZoom).toBe(5)
    expect(options.minNativeZoom).toBe(1)
    // At map zoom z the layer's level z - 1 covers the base's bounds: level width 2500 / 2^(4 - k)
    // in tiles of 512 map pixels equals the base's 5000 / 2^(5 - z) map pixels.
    for (let z = 1; z <= 5; z += 1) {
      const level = z + options.zoomOffset
      const layerColumns = Math.ceil(2500 / 2 ** (4 - level) / 256)
      const mapWidth = 5000 / 2 ** (5 - z)
      expect(Math.ceil(mapWidth / options.tileSize.x)).toBe(layerColumns)
    }
  })

  it('stretches a layer of another aspect ratio to the same bounds', () => {
    const options = tileOptions(space, { width: 4800, height: 600, nativeZoom: 5 })
    expect(options.tileSize.x).toBeCloseTo((256 * 5000) / 4800)
    expect(options.tileSize.y).toBeCloseTo(128)
    expect(options.bounds).toEqual(imageBounds(space))
  })
})
