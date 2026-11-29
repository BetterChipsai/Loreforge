import type { LatLngExpression, Map as LeafletMap } from 'leaflet'

/** Something a popover can be placed against: an element, or a point on the map. */
export interface Measurable {
  getBoundingClientRect(): DOMRect
}

/**
 * Where a popover opens and where focus goes back to: `anchor` is what it points at (an element,
 * or a point clicked inside an area), `focus` the element that had the keyboard (the pin, or the
 * area's label chip).
 */
export interface MapAnchor {
  anchor: Measurable
  focus: HTMLElement
}

/** A pin or an area's chip as Leaflet draws it: the focusable marker around what React renders. */
export function markerOf(element: HTMLElement): HTMLElement {
  return element.closest<HTMLElement>('.leaflet-marker-icon') ?? element
}

/**
 * A point on the map as a popover anchor (ADR-135). Measured afresh every time, so the popover
 * follows the point while the map pans and zooms. `contextElement` is the map's container, so a
 * popover whose point leaves the map hides (Floating UI's `hide`), and scrolling is watched there.
 */
export function pointAnchor(
  map: LeafletMap,
  latlng: LatLngExpression,
): Measurable & { contextElement: HTMLElement } {
  const container = map.getContainer()
  return {
    contextElement: container,
    getBoundingClientRect() {
      const point = map.latLngToContainerPoint(latlng)
      const box = container.getBoundingClientRect()
      return new DOMRect(box.left + point.x, box.top + point.y, 0, 0)
    },
  }
}
