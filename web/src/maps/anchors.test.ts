import type { Map as LeafletMap } from 'leaflet'
import { describe, expect, it, vi } from 'vitest'

import { markerOf, pointAnchor } from './anchors'

function rect({ x, y, width, height }: DOMRect) {
  return { x, y, width, height }
}

describe('a point on the map as a popover anchor', () => {
  it('is the point on screen, the map container’s corner plus the point within it, measured afresh', () => {
    const container = document.createElement('div')
    let box = DOMRect.fromRect({ x: 100, y: 50, width: 800, height: 600 })
    vi.spyOn(container, 'getBoundingClientRect').mockImplementation(() => box)
    const latLngToContainerPoint = vi.fn(() => ({ x: 30, y: 40 }))
    const map = { getContainer: () => container, latLngToContainerPoint } as unknown as LeafletMap

    const anchor = pointAnchor(map, [-5, 7])
    expect(anchor.contextElement).toBe(container)
    expect(rect(anchor.getBoundingClientRect())).toEqual({ x: 130, y: 90, width: 0, height: 0 })
    expect(latLngToContainerPoint).toHaveBeenCalledWith([-5, 7])

    // The page scrolled and the map panned: the anchor follows both.
    box = DOMRect.fromRect({ x: 100, y: 10, width: 800, height: 600 })
    latLngToContainerPoint.mockReturnValue({ x: 60, y: 45 })
    expect(rect(anchor.getBoundingClientRect())).toEqual({ x: 160, y: 55, width: 0, height: 0 })
  })
})

describe('the marker of a pin or a chip', () => {
  it('is Leaflet’s focusable element around what React renders, else the element itself', () => {
    const marker = document.createElement('div')
    marker.className = 'leaflet-marker-icon'
    const inner = document.createElement('span')
    marker.append(inner)
    expect(markerOf(inner)).toBe(marker)
    expect(markerOf(marker)).toBe(marker)
    const loose = document.createElement('span')
    expect(markerOf(loose)).toBe(loose)
  })
})
