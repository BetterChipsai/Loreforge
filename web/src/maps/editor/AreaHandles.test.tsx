import '@/i18n'

import { act, fireEvent, render } from '@testing-library/react'
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest'

import type { AreaShape } from '@/api/maps'
import { MapCanvas } from '@/maps/MapCanvas'
import { mapSpace } from '@/maps/mapCoords'

import { AreaHandles, type AreaHandlesProps, MAX_MIDPOINT_CORNERS } from './AreaHandles'
import { testMap } from './testing'

// Real Leaflet in jsdom, which lays nothing out: give every element a size (see MapCanvas.test).
beforeAll(() => {
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 800 })
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 600 })
})
afterAll(() => {
  Reflect.deleteProperty(HTMLElement.prototype, 'clientWidth')
  Reflect.deleteProperty(HTMLElement.prototype, 'clientHeight')
})

// A 2000 × 1000 image at its native size, centred: the pixel (x, y) is at (x − 600, y − 200) on
// the 800 × 600 screen.
const space = mapSpace({ width: 2000, height: 1000, nativeZoom: 3 })
const screenX = (x: number) => x - 600
const screenY = (y: number) => y - 200

const square: AreaShape = {
  kind: 'polygon',
  points: [
    { x: 900, y: 400 },
    { x: 1100, y: 400 },
    { x: 1100, y: 600 },
    { x: 900, y: 600 },
  ],
}

function renderHandles(shape: AreaShape) {
  const props: AreaHandlesProps = { shape, space, onDraft: vi.fn(), onCommit: vi.fn() }
  const view = render(
    <MapCanvas
      map={testMap()}
      floorId={null}
      overlayIds={new Set()}
      focus={{ x: 1000, y: 500, zoom: 0 }}
      label="The Vale"
    >
      <AreaHandles {...props} />
    </MapCanvas>,
  )
  return { ...props, ...view }
}

function handles(container: HTMLElement, kind?: string): HTMLElement[] {
  const selector = `.leaflet-lfHandles-pane .lf-handle-icon${kind ? `--${kind}` : ''}`
  return [...container.querySelectorAll<HTMLElement>(selector)]
}

function handle(container: HTMLElement, kind: string, index: number): HTMLElement {
  const found = handles(container, kind)[index]
  if (!found) throw new Error(`no ${kind} handle ${index}`)
  return found
}

/** A drag with the mouse from one image pixel to another, in two steps. */
function drag(element: HTMLElement, from: { x: number; y: number }, to: { x: number; y: number }) {
  const at = (x: number, y: number) => ({ clientX: screenX(x), clientY: screenY(y), button: 0, which: 1 })
  act(() => {
    fireEvent.mouseDown(element, at(from.x, from.y))
    fireEvent.mouseMove(element, at((from.x + to.x) / 2, (from.y + to.y) / 2))
  })
  act(() => {
    fireEvent.mouseMove(element, at(to.x, to.y))
  })
  act(() => {
    fireEvent.mouseUp(element, at(to.x, to.y))
  })
}

describe('the open area’s edit handles', () => {
  it('has a handle on every corner and in the middle of every edge, none focusable', () => {
    const { container } = renderHandles(square)
    expect(handles(container, 'vertex')).toHaveLength(4)
    expect(handles(container, 'midpoint')).toHaveLength(4)
    for (const element of handles(container)) {
      expect(element).toHaveClass('leaflet-interactive')
      expect(element).not.toHaveAttribute('tabindex')
      expect(element).not.toHaveAttribute('style', expect.stringContaining('background'))
    }
  })

  it('offers no midpoints past 200 corners', () => {
    const ring = (n: number): AreaShape => ({
      kind: 'polygon',
      points: Array.from({ length: n }, (_, i) => ({
        x: Math.round(1000 + 400 * Math.cos((2 * Math.PI * i) / n)),
        y: Math.round(500 + 400 * Math.sin((2 * Math.PI * i) / n)),
      })),
    })
    const capped = renderHandles(ring(MAX_MIDPOINT_CORNERS))
    expect(handles(capped.container, 'midpoint')).toHaveLength(MAX_MIDPOINT_CORNERS)
    capped.unmount()
    const many = renderHandles(ring(MAX_MIDPOINT_CORNERS + 1))
    expect(handles(many.container, 'vertex')).toHaveLength(MAX_MIDPOINT_CORNERS + 1)
    expect(handles(many.container, 'midpoint')).toHaveLength(0)
  })

  it('has four corners on a rectangle and a radius on a circle', () => {
    const rectangle = renderHandles({ kind: 'rectangle', x: 900, y: 400, width: 200, height: 100 })
    expect(handles(rectangle.container, 'corner')).toHaveLength(4)
    expect(handles(rectangle.container)).toHaveLength(4)
    rectangle.unmount()
    const circle = renderHandles({ kind: 'circle', x: 1000, y: 500, radius: 100 })
    expect(handles(circle.container, 'radius')).toHaveLength(1)
    expect(handles(circle.container)).toHaveLength(1)
  })

  it('moves a corner, showing only that handle while it is dragged', () => {
    const { container, onDraft, onCommit } = renderHandles(square)
    const corner = handle(container, 'vertex', 2)
    act(() => {
      fireEvent.mouseDown(corner, { clientX: screenX(1100), clientY: screenY(600), button: 0, which: 1 })
      fireEvent.mouseMove(corner, { clientX: screenX(1120), clientY: screenY(610) })
    })
    expect(handles(container)).toEqual([corner])
    expect(onDraft).toHaveBeenLastCalledWith({
      kind: 'polygon',
      points: [
        { x: 900, y: 400 },
        { x: 1100, y: 400 },
        { x: 1120, y: 610 },
        { x: 900, y: 600 },
      ],
    })
    act(() => {
      fireEvent.mouseUp(corner, { clientX: screenX(1120), clientY: screenY(610) })
    })
    expect(onCommit).toHaveBeenCalledExactlyOnceWith({
      kind: 'polygon',
      points: [
        { x: 900, y: 400 },
        { x: 1100, y: 400 },
        { x: 1120, y: 610 },
        { x: 900, y: 600 },
      ],
    })
    expect(handles(container)).toHaveLength(8)
  })

  it('adds a corner where an edge’s middle is dragged to', () => {
    const { container, onCommit } = renderHandles(square)
    // The middle of the top edge, pulled up.
    drag(handle(container, 'midpoint', 0), { x: 1000, y: 400 }, { x: 1000, y: 350 })
    expect(onCommit).toHaveBeenCalledExactlyOnceWith({
      kind: 'polygon',
      points: [
        { x: 900, y: 400 },
        { x: 1000, y: 350 },
        { x: 1100, y: 400 },
        { x: 1100, y: 600 },
        { x: 900, y: 600 },
      ],
    })
  })

  it('resizes a rectangle from a corner and a circle from its edge, kept on the image', () => {
    const rectangle = renderHandles({ kind: 'rectangle', x: 900, y: 400, width: 200, height: 100 })
    drag(handle(rectangle.container, 'corner', 2), { x: 1100, y: 500 }, { x: 1150, y: 560 })
    expect(rectangle.onCommit).toHaveBeenCalledExactlyOnceWith({
      kind: 'rectangle',
      x: 900,
      y: 400,
      width: 250,
      height: 160,
    })
    rectangle.unmount()

    const circle = renderHandles({ kind: 'circle', x: 1000, y: 900, radius: 50 })
    drag(handle(circle.container, 'radius', 0), { x: 1050, y: 900 }, { x: 1300, y: 900 })
    // No further than the bottom edge, 100 px below the centre.
    expect(circle.onCommit).toHaveBeenCalledExactlyOnceWith({ kind: 'circle', x: 1000, y: 900, radius: 100 })
  })

  it('drops the draft when a drag changes nothing after all', () => {
    // As large as it can be: dragged further out, the radius stays.
    const { container, onDraft, onCommit } = renderHandles({ kind: 'circle', x: 1000, y: 900, radius: 100 })
    drag(handle(container, 'radius', 0), { x: 1100, y: 900 }, { x: 1250, y: 900 })
    expect(onCommit).not.toHaveBeenCalled()
    expect(onDraft).toHaveBeenLastCalledWith(null)
  })

  it('removes a corner on a double click while more than three are left', () => {
    const four = renderHandles(square)
    fireEvent.dblClick(handle(four.container, 'vertex', 1))
    expect(four.onCommit).toHaveBeenCalledExactlyOnceWith({
      kind: 'polygon',
      points: [
        { x: 900, y: 400 },
        { x: 1100, y: 600 },
        { x: 900, y: 600 },
      ],
    })
    four.unmount()
    const three = renderHandles({
      kind: 'polygon',
      points: [
        { x: 900, y: 400 },
        { x: 1100, y: 400 },
        { x: 1000, y: 600 },
      ],
    })
    fireEvent.dblClick(handle(three.container, 'vertex', 1))
    expect(three.onCommit).not.toHaveBeenCalled()
  })

  it('removes nothing on a double click of a handle that isn’t a corner', () => {
    const four = renderHandles(square)
    fireEvent.dblClick(handle(four.container, 'midpoint', 1))
    expect(four.onCommit).not.toHaveBeenCalled()
    four.unmount()
    const rectangle = renderHandles({ kind: 'rectangle', x: 900, y: 400, width: 200, height: 100 })
    fireEvent.dblClick(handle(rectangle.container, 'corner', 0))
    expect(rectangle.onCommit).not.toHaveBeenCalled()
    rectangle.unmount()
    const circle = renderHandles({ kind: 'circle', x: 1000, y: 500, radius: 100 })
    fireEvent.dblClick(handle(circle.container, 'radius', 0))
    expect(circle.onCommit).not.toHaveBeenCalled()
  })
})
