import '@/i18n'

import { fireEvent, render, screen, within } from '@testing-library/react'
import type { Map as LeafletMap } from 'leaflet'
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest'

import { placeKey } from '@/maps/places'

import { EditorCanvas, type EditorCanvasProps } from './EditorCanvas'
import { EMPTY_SELECTION, selectOnly } from './selection'
import { ALL, testMap, testPin } from './testing'

// Leaflet sizes the map from its container, which jsdom never lays out: give it a size.
beforeAll(() => {
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 800 })
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 600 })
})
afterAll(() => {
  Reflect.deleteProperty(HTMLElement.prototype, 'clientWidth')
  Reflect.deleteProperty(HTMLElement.prototype, 'clientHeight')
})

const map = testMap({
  pins: [testPin('a', { label: 'Emberfall' }, ALL), testPin('b', { label: 'Old tower', x: 300 })],
})

function renderCanvas(extra: Partial<EditorCanvasProps> = {}) {
  const props: EditorCanvasProps = {
    map,
    floorId: null,
    overlayIds: new Set(),
    selection: EMPTY_SELECTION,
    label: 'The Vale, being edited',
    onMapClick: vi.fn(),
    onActivate: vi.fn(),
    onMove: vi.fn(),
    onLeaflet: vi.fn(),
    ...extra,
  }
  const view = render(<EditorCanvas {...props} />)
  const surface = view.container.querySelector<HTMLElement>('.leaflet-container')
  if (!surface) throw new Error('no map')
  return { ...props, ...view, surface }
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
})
