import '@/i18n'

import { act, fireEvent, render, screen, within } from '@testing-library/react'
import type { Map as LeafletMap } from 'leaflet'

import type { AreaShape, MapView } from '@/api/maps'
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest'

import { mapSpace, toLatLng } from '@/maps/mapCoords'
import { placeKey } from '@/maps/places'

import { type Draft, emptyDraft } from './drawing'
import { EditorCanvas, type EditorCanvasProps } from './EditorCanvas'
import { EMPTY_SELECTION, selectOnly } from './selection'
import { ALL, testArea, testMap, testPin } from './testing'

// Leaflet sizes the map from its container, which jsdom never lays out: give it a size.
beforeAll(() => {
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 800 })
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 600 })
})
afterAll(() => {
  Reflect.deleteProperty(HTMLElement.prototype, 'clientWidth')
  Reflect.deleteProperty(HTMLElement.prototype, 'clientHeight')
})

// The image fills the middle of the 800 × 600 window: (1000, 500) is at (400, 300). The kingdom
// covers most of it, the swamp lies inside it, and the cellar is on another floor.
const map = testMap({
  pins: [testPin('a', { label: 'Emberfall' }, ALL), testPin('b', { label: 'Old tower', x: 300 })],
  areas: [
    testArea('swamp', { label: 'The swamp', shape: { kind: 'circle', x: 1000, y: 500, radius: 100 } }, ALL),
    testArea('kingdom', {
      label: 'Kingdom',
      shape: { kind: 'rectangle', x: 200, y: 100, width: 1600, height: 800 },
    }),
    testArea('cellar', { label: 'Cellar', floorId: 'mines' }),
  ],
})

const space = mapSpace({ width: 2000, height: 1000, nativeZoom: 3 })

function renderCanvas(extra: Partial<EditorCanvasProps> = {}) {
  const props: EditorCanvasProps = {
    map,
    floorId: null,
    overlayIds: new Set(),
    selection: EMPTY_SELECTION,
    label: 'The Vale, being edited',
    tool: 'pin',
    draft: null,
    onMapClick: vi.fn(),
    onDraw: vi.fn(),
    onActivate: vi.fn(),
    onActivateArea: vi.fn(),
    onMove: vi.fn(),
    onReshape: vi.fn(() => Promise.resolve()),
    onLeaflet: vi.fn(),
    ...extra,
  }
  const view = render(<EditorCanvas {...props} />)
  const surface = view.container.querySelector<HTMLElement>('.leaflet-container')
  if (!surface) throw new Error('no map')
  const leaflet = () => {
    const instance = vi.mocked(props.onLeaflet).mock.calls.at(-1)?.[0]
    if (!instance) throw new Error('no Leaflet map')
    return instance
  }
  return { props, ...props, ...view, surface, leaflet }
}

/** A drawing tool with this draft. */
function drawing(draft: Draft): Partial<EditorCanvasProps> {
  return { tool: draft.tool, draft }
}

function handlesOf(container: HTMLElement): HTMLElement[] {
  return [...container.querySelectorAll<HTMLElement>('.leaflet-lfHandles-pane .lf-handle-icon')]
}

/** The path of an area, by the order areas are drawn in (largest first). */
function areaPaths(container: HTMLElement): SVGPathElement[] {
  return [...container.querySelectorAll<SVGPathElement>('.leaflet-overlay-pane path.lf-area')]
}

/** The path of one area, by its label chip's area id. */
function pathOf(container: HTMLElement, label: string): SVGPathElement {
  const chip = screen.getByRole('button', { name: new RegExp(`^${label}`) })
  const index = [...container.querySelectorAll('.leaflet-lfAreaLabels-pane .lf-area-label-icon')].indexOf(
    chip,
  )
  const path = areaPaths(container)[index]
  if (!path) throw new Error(`no path for ${label}`)
  return path
}

/** Where the image pixel (x, y) is on screen, as Leaflet has the map now. */
function screenPoint(leaflet: LeafletMap, x: number, y: number) {
  const point = leaflet.latLngToContainerPoint(toLatLng(space, x, y))
  return { clientX: point.x, clientY: point.y, button: 0, which: 1 }
}

/** A drag with the mouse between two image pixels. */
function drag(leaflet: LeafletMap, element: Element, from: [number, number], to: [number, number]) {
  const at = (x: number, y: number) => screenPoint(leaflet, x, y)
  act(() => {
    fireEvent.mouseDown(element, at(...from))
    fireEvent.mouseMove(element, at((from[0] + to[0]) / 2, (from[1] + to[1]) / 2))
  })
  act(() => {
    fireEvent.mouseMove(element, at(...to))
  })
  act(() => {
    fireEvent.mouseUp(element, at(...to))
  })
}

async function nextFrame() {
  await act(async () => {
    await new Promise((resolve) => requestAnimationFrame(resolve))
  })
}

/** A click on the map in the middle of the window, where the image is. */
function clickMap(surface: HTMLElement, init: MouseEventInit = {}) {
  fireEvent.click(surface, { clientX: 400, clientY: 300, detail: 1, ...init })
}

describe('EditorCanvas', () => {
  it('adds a pin where the map is clicked', () => {
    const { surface, onMapClick } = renderCanvas()
    clickMap(surface)
    expect(onMapClick).toHaveBeenCalledTimes(1)
  })

  it('doesn’t zoom on a double click, and adds one pin for it, not two', () => {
    const { surface, onMapClick, onLeaflet } = renderCanvas()
    const leaflet = vi.mocked(onLeaflet).mock.calls.at(-1)?.[0] as LeafletMap
    expect(leaflet.doubleClickZoom.enabled()).toBe(false)
    clickMap(surface, { detail: 1 })
    clickMap(surface, { detail: 2 })
    fireEvent.dblClick(surface, { clientX: 400, clientY: 300, detail: 2 })
    expect(onMapClick).toHaveBeenCalledTimes(1)
  })

  it.each([['shiftKey'], ['ctrlKey'], ['metaKey']] as const)(
    'adds no pin for a click with %s held, which selects pins',
    (key) => {
      const { surface, onMapClick } = renderCanvas()
      clickMap(surface, { [key]: true })
      expect(onMapClick).not.toHaveBeenCalled()
    },
  )

  it('says which pins are selected, and which not every player can see', () => {
    renderCanvas({ selection: selectOnly(placeKey('pin', 'b')) })
    const region = screen.getByRole('region', { name: 'The Vale, being edited' })
    expect(within(region).getByRole('button', { name: 'Emberfall' })).toHaveAttribute('aria-pressed', 'false')
    const tower = within(region).getByRole('button', { name: /^Old tower/ })
    expect(tower).toHaveAttribute('aria-pressed', 'true')
    expect(tower).toHaveAccessibleName('Old tower, not every player can see this pin')
  })

  it('tells the editor when a pin is chosen from the keyboard', () => {
    const { onActivate } = renderCanvas()
    const pin = screen.getByRole('button', { name: 'Emberfall' })
    fireEvent.keyDown(pin, { key: 'Enter' })
    expect(onActivate).toHaveBeenLastCalledWith(expect.objectContaining({ id: 'a' }), false, true)
    fireEvent.keyDown(pin, { key: 'Enter', shiftKey: true })
    expect(onActivate).toHaveBeenLastCalledWith(expect.objectContaining({ id: 'a' }), true, true)
    fireEvent.click(pin)
    expect(onActivate).toHaveBeenLastCalledWith(expect.objectContaining({ id: 'a' }), false, false)
  })

  it('draws the areas of the floor being edited, largest first, sealed and selected', () => {
    const { container } = renderCanvas({ selection: selectOnly(placeKey('area', 'swamp')) })
    const region = screen.getByRole('region', { name: 'The Vale, being edited' })
    const paths = areaPaths(container)
    expect(paths).toHaveLength(2)
    // The kingdom under the swamp, so the swamp's chip and outline stay on top.
    expect(paths[0]).toHaveClass('lf-area--sealed')
    expect(paths[1]).toHaveClass('lf-area--selected')
    expect(paths[1]).not.toHaveClass('lf-area--sealed')
    expect(
      within(region).getByRole('button', { name: 'Kingdom, not every player can see this area' }),
    ).toHaveAttribute('aria-pressed', 'false')
    expect(within(region).getByRole('button', { name: 'The swamp, area' })).toHaveAttribute(
      'aria-pressed',
      'true',
    )
    expect(within(region).queryByRole('button', { name: /Cellar/ })).not.toBeInTheDocument()
  })

  it('drops a pin for a click inside an area: its fill takes no clicks', () => {
    const { container, surface, onMapClick, onActivateArea } = renderCanvas()
    for (const path of areaPaths(container)) expect(path).not.toHaveClass('leaflet-interactive')
    const [, swamp] = areaPaths(container)
    if (!swamp) throw new Error('no swamp')
    fireEvent.click(swamp, { clientX: 400, clientY: 300, detail: 1 })
    expect(onMapClick).toHaveBeenCalledTimes(1)
    expect(onActivateArea).not.toHaveBeenCalled()
    clickMap(surface)
    expect(onMapClick).toHaveBeenCalledTimes(2)
  })

  it('selects an area by its label chip, with Shift adding it, also from the keyboard', () => {
    const { onActivateArea, onMapClick } = renderCanvas()
    const chip = screen.getByRole('button', { name: 'The swamp, area' })
    fireEvent.click(chip)
    expect(onActivateArea).toHaveBeenLastCalledWith(expect.objectContaining({ id: 'swamp' }), false, false)
    fireEvent.click(chip, { shiftKey: true })
    expect(onActivateArea).toHaveBeenLastCalledWith(expect.objectContaining({ id: 'swamp' }), true, false)
    fireEvent.keyDown(chip, { key: 'Enter' })
    expect(onActivateArea).toHaveBeenLastCalledWith(expect.objectContaining({ id: 'swamp' }), false, true)
    // The chip's click is the area's, not the map's.
    expect(onMapClick).not.toHaveBeenCalled()
  })

  it('sets points of the shape being drawn instead of adding pins', () => {
    const { container, surface, onMapClick, onDraw } = renderCanvas(drawing(emptyDraft('polygon')))
    expect(container.querySelector('.lf-map')).toHaveClass('lf-map--drawing')
    clickMap(surface)
    clickMap(surface, { detail: 2 })
    expect(onMapClick).not.toHaveBeenCalled()
    expect(onDraw).toHaveBeenNthCalledWith(1, { type: 'click', point: { x: 1000, y: 500 }, detail: 1 })
    expect(onDraw).toHaveBeenNthCalledWith(2, { type: 'click', point: { x: 1000, y: 500 }, detail: 2 })
    // Shift-clicks select; they set no point.
    clickMap(surface, { shiftKey: true })
    expect(onDraw).toHaveBeenCalledTimes(2)
  })

  it('takes a point just past the image’s edge, which a pin can’t have', () => {
    const pinTool = renderCanvas()
    fireEvent.click(pinTool.surface, { clientX: 2, clientY: 2, detail: 1 })
    expect(pinTool.onMapClick).not.toHaveBeenCalled()
    pinTool.unmount()

    const { surface, onDraw } = renderCanvas(drawing(emptyDraft('rectangle')))
    fireEvent.click(surface, { clientX: 2, clientY: 2, detail: 1 })
    const point = vi.mocked(onDraw).mock.calls[0]?.[0]
    expect(point).toMatchObject({ type: 'click', detail: 1 })
    // Pulled onto the image as the point is set (`step`).
    expect(point?.type === 'click' && point.point.x < 0 && point.point.y < 0).toBe(true)
  })

  it('shows the points set so far; only a closable polygon’s first corner takes a click', () => {
    const two: Draft = {
      tool: 'polygon',
      points: [
        { x: 800, y: 400 },
        { x: 1200, y: 400 },
      ],
    }
    const { container, rerender, onDraw, props } = renderCanvas(drawing(two))
    expect(handlesOf(container)).toHaveLength(2)
    for (const handle of handlesOf(container)) expect(handle).not.toHaveClass('leaflet-interactive')

    const three: Draft = { tool: 'polygon', points: [...two.points, { x: 1000, y: 700 }] }
    rerender(<EditorCanvas {...props} {...drawing(three)} />)
    const handles = handlesOf(container)
    expect(handles).toHaveLength(3)
    const first = container.querySelector('.lf-handle-icon--first')
    expect(first).toHaveClass('leaflet-interactive')
    for (const handle of handles.filter((handle) => handle !== first)) {
      expect(handle).not.toHaveClass('leaflet-interactive')
    }
    // Not focusable: the keyboard draws at the centre cross.
    expect(first).not.toHaveAttribute('tabindex')
    if (!first) throw new Error('no first corner')
    fireEvent.click(first)
    expect(onDraw).toHaveBeenCalledExactlyOnceWith({ type: 'closeOnFirst' })
  })

  it('previews the shape as the pointer moves', async () => {
    const { container, surface, rerender, props } = renderCanvas(
      drawing({ tool: 'polygon', points: [{ x: 800, y: 400 }] }),
    )
    expect(container.querySelector('path.lf-area-draft-edge')).toBeNull()
    fireEvent.mouseMove(surface, { clientX: 400, clientY: 300 })
    await nextFrame()
    const edge = container.querySelector('.leaflet-overlay-pane path.lf-area-draft-edge')
    expect(edge).not.toBeNull()
    expect(edge).not.toHaveClass('leaflet-interactive')
    expect(edge).not.toHaveAttribute('style')

    rerender(<EditorCanvas {...props} {...drawing({ tool: 'rectangle', points: [{ x: 800, y: 400 }] })} />)
    expect(container.querySelector('path.lf-area-draft')).not.toBeNull()
    fireEvent.mouseOut(surface)
    await nextFrame()
    expect(container.querySelector('path.lf-area-draft')).toBeNull()
  })

  it('draws from the keyboard on the map: Space at the centre, Enter finishes, Backspace removes', () => {
    const { surface, onDraw } = renderCanvas(drawing(emptyDraft('polygon')))
    fireEvent.keyDown(surface, { key: ' ' })
    expect(onDraw).toHaveBeenLastCalledWith({ type: 'click', point: { x: 1000, y: 500 }, detail: 1 })
    fireEvent.keyDown(surface, { key: 'Enter' })
    expect(onDraw).toHaveBeenLastCalledWith({ type: 'finish' })
    fireEvent.keyDown(surface, { key: 'Backspace' })
    expect(onDraw).toHaveBeenLastCalledWith({ type: 'undo' })
    // Space on a pin is the pin's.
    vi.mocked(onDraw).mockClear()
    fireEvent.keyDown(screen.getByRole('button', { name: 'Emberfall' }), { key: ' ' })
    expect(onDraw).not.toHaveBeenCalled()
  })

  it('leaves the keys of what is focused on the map to it: the zoom buttons, pins and chips', () => {
    const three: Draft = {
      tool: 'polygon',
      points: [
        { x: 100, y: 100 },
        { x: 400, y: 100 },
        { x: 300, y: 400 },
      ],
    }
    const { container, onDraw } = renderCanvas(drawing(three))
    const zoomIn = container.querySelector<HTMLElement>('a.leaflet-control-zoom-in')
    if (!zoomIn) throw new Error('no zoom control')
    // Not cancelled: Enter on "Zoom in" zooms, and nothing is finished or removed.
    for (const key of ['Enter', 'Backspace', ' ']) expect(fireEvent.keyDown(zoomIn, { key })).toBe(true)
    for (const target of [
      screen.getByRole('button', { name: 'Emberfall' }),
      screen.getByRole('button', { name: 'The swamp, area' }),
    ]) {
      for (const key of ['Enter', 'Backspace', ' ']) fireEvent.keyDown(target, { key })
    }
    expect(onDraw).not.toHaveBeenCalled()
  })

  it('describes the focused map with what to do next while a shape tool is chosen', () => {
    const { surface, rerender, props } = renderCanvas({
      ...drawing(emptyDraft('polygon')),
      drawingHelp: 'next keys',
    })
    expect(surface).toHaveAttribute('aria-describedby', 'next keys')
    rerender(<EditorCanvas {...props} tool="pin" draft={null} />)
    expect(surface).not.toHaveAttribute('aria-describedby')
  })

  it('leaves the keys alone with the pin tool', () => {
    const { surface, onDraw } = renderCanvas()
    fireEvent.keyDown(surface, { key: ' ' })
    fireEvent.keyDown(surface, { key: 'Enter' })
    expect(onDraw).not.toHaveBeenCalled()
  })

  it('selects nothing while a shape has points', () => {
    const { onActivate, onActivateArea } = renderCanvas(
      drawing({ tool: 'circle', points: [{ x: 800, y: 400 }] }),
    )
    fireEvent.click(screen.getByRole('button', { name: 'Emberfall' }))
    fireEvent.keyDown(screen.getByRole('button', { name: 'The swamp, area' }), { key: 'Enter' })
    expect(onActivate).not.toHaveBeenCalled()
    expect(onActivateArea).not.toHaveBeenCalled()
  })

  describe('the open area', () => {
    const openSwamp = { selection: selectOnly(placeKey('area', 'swamp')) }

    it('has edit handles for its shape, and none while a shape is drawn', () => {
      const { container, rerender, props } = renderCanvas(openSwamp)
      expect(handlesOf(container)).toHaveLength(1)
      expect(container.querySelector('.lf-handle-icon--radius')).not.toBeNull()
      rerender(<EditorCanvas {...props} selection={selectOnly(placeKey('area', 'kingdom'))} />)
      expect(container.querySelectorAll('.lf-handle-icon--corner')).toHaveLength(4)
      rerender(<EditorCanvas {...props} {...drawing(emptyDraft('polygon'))} />)
      expect(handlesOf(container)).toHaveLength(0)
      // A pin's selection has none.
      rerender(<EditorCanvas {...props} selection={selectOnly(placeKey('pin', 'a'))} />)
      expect(handlesOf(container)).toHaveLength(0)
    })

    it('shows a dragged shape, then snaps back when the change is refused', async () => {
      let answer: () => void = () => undefined
      const onReshape = vi.fn(() => new Promise<void>((resolve) => (answer = resolve)))
      const { container, leaflet } = renderCanvas({ ...openSwamp, onReshape })
      const path = pathOf(container, 'The swamp')
      const before = path.getAttribute('d')
      const radius = container.querySelector('.lf-handle-icon--radius')
      if (!radius) throw new Error('no radius handle')
      drag(leaflet(), radius, [1100, 500], [1152, 500])
      expect(onReshape).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ id: 'swamp' }), {
        kind: 'circle',
        x: 1000,
        y: 500,
        radius: 152,
      })
      expect(path.getAttribute('d')).not.toBe(before)
      // Refused: the editor's map never changed, so the area is back as it was.
      await act(async () => {
        answer()
        await Promise.resolve()
      })
      expect(path.getAttribute('d')).toBe(before)
    })

    it('shows what the map holds once the change is held, and the old shape once it is let go', () => {
      const onReshape = vi.fn(() => new Promise<void>(() => undefined))
      const { container, rerender, props, leaflet } = renderCanvas({ ...openSwamp, onReshape })
      const path = pathOf(container, 'The swamp')
      const before = path.getAttribute('d')
      const radius = container.querySelector('.lf-handle-icon--radius')
      if (!radius) throw new Error('no radius handle')
      drag(leaflet(), radius, [1100, 500], [1152, 500])
      const dragged = path.getAttribute('d')
      const held: MapView = {
        ...map,
        areas: (map.areas ?? []).map((area) =>
          area.id === 'swamp' ? { ...area, shape: { kind: 'circle', x: 1000, y: 500, radius: 152 } } : area,
        ),
      }
      rerender(<EditorCanvas {...props} map={held} />)
      expect(path.getAttribute('d')).toBe(dragged)
      // The server refused and the hold was let go: the dragged shape doesn't come back.
      rerender(<EditorCanvas {...props} map={map} />)
      expect(path.getAttribute('d')).toBe(before)
    })

    /** A polygon with four corners, open, with its handles. */
    function renderField() {
      const field = testMap({
        areas: [
          testArea('field', {
            label: 'Field',
            shape: {
              kind: 'polygon',
              points: [
                { x: 500, y: 200 },
                { x: 1500, y: 200 },
                { x: 1500, y: 800 },
                { x: 500, y: 800 },
              ],
            },
          }),
        ],
      })
      return renderCanvas({ map: field, selection: selectOnly(placeKey('area', 'field')) })
    }

    it('adds no pin for a click on a handle', () => {
      const { container, onMapClick, onReshape, leaflet } = renderField()
      const midpoint = container.querySelector('.lf-handle-icon--midpoint')
      if (!midpoint) throw new Error('no midpoint handle')
      fireEvent.click(midpoint, { ...screenPoint(leaflet(), 1000, 200), detail: 1 })
      expect(onMapClick).not.toHaveBeenCalled()
      expect(onReshape).not.toHaveBeenCalled()
    })

    it('adds no pin for the double click that removes a corner', () => {
      const { container, onMapClick, onReshape, leaflet } = renderField()
      const vertex = container.querySelector('.lf-handle-icon--vertex')
      if (!vertex) throw new Error('no vertex handle')
      act(() => {
        const at = screenPoint(leaflet(), 500, 200)
        fireEvent.click(vertex, { ...at, detail: 1 })
        fireEvent.click(vertex, { ...at, detail: 2 })
        fireEvent.dblClick(vertex, { ...at, detail: 2 })
      })
      expect(onReshape).toHaveBeenCalledTimes(1)
      expect(onMapClick).not.toHaveBeenCalled()
    })

    it('shows the shape following a handle while it is dragged', () => {
      const onReshape = vi.fn(() => new Promise<void>(() => undefined))
      const { container, leaflet } = renderCanvas({ ...openSwamp, onReshape })
      const path = pathOf(container, 'The swamp')
      const before = path.getAttribute('d')
      const radius = container.querySelector('.lf-handle-icon--radius')
      if (!radius) throw new Error('no radius handle')
      const at = (x: number, y: number) => screenPoint(leaflet(), x, y)
      act(() => {
        fireEvent.mouseDown(radius, at(1100, 500))
        fireEvent.mouseMove(radius, at(1126, 500))
      })
      act(() => {
        fireEvent.mouseMove(radius, at(1152, 500))
      })
      // Not yet dropped: nothing is sent, and the path already shows the new radius.
      expect(onReshape).not.toHaveBeenCalled()
      expect(path.getAttribute('d')).not.toBe(before)
    })

    it('keeps the label chip under the pointer while it moves the area, also past the edge', () => {
      const onReshape = vi.fn(() => new Promise<void>(() => undefined))
      const { container, leaflet } = renderCanvas({ ...openSwamp, onReshape })
      const path = pathOf(container, 'The swamp')
      const before = path.getAttribute('d')
      const chip = screen.getByRole('button', { name: 'The swamp, area' })
      const at = (x: number, y: number) => screenPoint(leaflet(), x, y)
      act(() => {
        fireEvent.mouseDown(chip, at(1000, 500))
        fireEvent.mouseMove(chip, at(1400, 500))
      })
      act(() => {
        fireEvent.mouseMove(chip, at(1960, 500))
      })
      expect(onReshape).not.toHaveBeenCalled()
      expect(path.getAttribute('d')).not.toBe(before)
      // The shape stops at the edge (its centre at 1900); the chip stays where Leaflet drags it.
      const position = (chip as unknown as { _leaflet_pos: { x: number } })._leaflet_pos
      const pointer = leaflet().latLngToLayerPoint(toLatLng(space, 1960, 500))
      expect(Math.abs(position.x - pointer.x)).toBeLessThan(1)
    })

    it('edits a stored shape partly off the image from the part on it', () => {
      const off = testMap({
        areas: [
          testArea('edge', {
            label: 'Edge',
            shape: { kind: 'rectangle', x: 1900, y: 100, width: 300, height: 100 },
          }),
        ],
      })
      const { container, leaflet } = renderCanvas({
        map: off,
        selection: selectOnly(placeKey('area', 'edge')),
      })
      const xs = [...container.querySelectorAll('.lf-handle-icon--corner')].map(
        (corner) => (corner as unknown as { _leaflet_pos: { x: number } })._leaflet_pos.x,
      )
      const edge = leaflet().latLngToLayerPoint(toLatLng(space, 2000, 100)).x
      expect(Math.max(...xs)).toBeCloseTo(edge, 0)
    })

    it('moves the whole area when its label chip is dragged', () => {
      const { container, onReshape, onActivateArea, leaflet } = renderCanvas(openSwamp)
      const chip = screen.getByRole('button', { name: 'The swamp, area' })
      expect(chip).toHaveClass('leaflet-marker-draggable')
      drag(leaflet(), chip, [1000, 500], [1052, 520])
      const moved: AreaShape = { kind: 'circle', x: 1052, y: 520, radius: 100 }
      expect(onReshape).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ id: 'swamp' }), moved)
      // A drag isn't a click: the selection stays.
      expect(onActivateArea).not.toHaveBeenCalled()
      expect(handlesOf(container)).toHaveLength(1)
      // Only the open area moves.
      expect(screen.getByRole('button', { name: /^Kingdom/ })).not.toHaveClass('leaflet-marker-draggable')
    })
  })
})
