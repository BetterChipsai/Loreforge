import '@/i18n'

import { fireEvent, render } from '@testing-library/react'
import L from 'leaflet'
import { type ReactNode, StrictMode } from 'react'
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest'

import type { AreaShape, AreaView, MapView, PinGroupView } from '@/api/maps'
import { testGroup, testMap } from '@/maps/editor/testing'

import { stackKey } from './areaGeometry'
import { MapArea, type MapAreaProps } from './MapArea'
import { MapCanvas } from './MapCanvas'
import { mapSpace } from './mapCoords'

// Real Leaflet in jsdom, which lays nothing out: give every element a size (see MapCanvas.test).
beforeAll(() => {
  Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 800 })
  Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 600 })
})
afterAll(() => {
  Reflect.deleteProperty(HTMLElement.prototype, 'clientWidth')
  Reflect.deleteProperty(HTMLElement.prototype, 'clientHeight')
})

// A 2000 × 1000 image, native zoom 3, opened at native size on (1000, 500).
const map: MapView = testMap()
const space = mapSpace({ width: 2000, height: 1000, nativeZoom: 3 })
const moss: PinGroupView = testGroup('towns', { color: 'moss' })

const rectangle: AreaShape = { kind: 'rectangle', x: 900, y: 420, width: 200, height: 160 }

function testArea(extra: Partial<AreaView> = {}): AreaView {
  return { id: 'grimwood', label: 'The Grimwood', showLabel: true, shape: rectangle, ...extra }
}

function onMap(children: ReactNode, onMapClick?: (x: number, y: number) => void) {
  return (
    <MapCanvas
      map={map}
      floorId={null}
      overlayIds={new Set()}
      focus={{ x: 1000, y: 500, zoom: 0 }}
      label="The Vale"
      onMapClick={onMapClick}
    >
      {children}
    </MapCanvas>
  )
}

function area(props: Partial<MapAreaProps> = {}) {
  return <MapArea area={testArea()} space={space} {...props} />
}

function pathOf(root: HTMLElement): SVGPathElement {
  const paths = root.querySelectorAll<SVGPathElement>('.leaflet-overlay-pane path')
  expect(paths).toHaveLength(1)
  const path = paths[0]
  if (!path) throw new Error('no path')
  return path
}

function chipOf(root: HTMLElement): HTMLElement {
  const chip = root.querySelector<HTMLElement>('.leaflet-lfAreaLabels-pane .lf-area-label-icon')
  if (!chip) throw new Error('no label chip')
  return chip
}

describe('an area on the map', () => {
  it('can draw vectors in jsdom at all (the setup stub)', () => {
    expect(L.Browser.svg).toBe(true)
  })

  it('is one SVG path in the overlay pane, coloured by classes alone', () => {
    const { container, rerender } = render(onMap(area({ area: testArea({ color: 'wax' }), group: moss })))
    const path = pathOf(container)
    expect(path).toHaveClass('lf-area', 'lf-pin--wax', 'leaflet-interactive')
    expect(path).not.toHaveAttribute('style')

    // No colour of its own: the group's, else ink.
    rerender(onMap(area({ group: moss })))
    expect(pathOf(container)).toHaveClass('lf-pin--moss')
    expect(pathOf(container)).not.toHaveClass('lf-pin--wax')
    rerender(onMap(area()))
    expect(pathOf(container)).toHaveClass('lf-pin--ink')
  })

  it('has its classes from the first paint under StrictMode, where Leaflet builds the path twice', () => {
    const { container } = render(
      <StrictMode>{onMap(area({ area: testArea({ color: 'sea' }), highlighted: true }))}</StrictMode>,
    )
    expect(pathOf(container)).toHaveClass('lf-area', 'lf-pin--sea', 'lf-area--highlighted')
  })

  it('builds a new path with all its classes when its shape becomes another kind', () => {
    const round: AreaShape = { kind: 'circle', x: 1000, y: 500, radius: 64 }
    const shown = (shape: AreaShape) => (
      <StrictMode>
        {onMap(
          area({ area: testArea({ color: 'sea', shape }), highlighted: true, selected: true, sealed: true }),
        )}
      </StrictMode>
    )
    const { container, rerender } = render(shown(rectangle))
    const pane = container.querySelector('.leaflet-overlay-pane')
    if (!pane) throw new Error('no overlay pane')
    // Class changes on paths already in the document: none, when a path is built with its classes.
    const observer = new MutationObserver(() => undefined)
    observer.observe(pane, { subtree: true, attributes: true, attributeFilter: ['class'] })
    for (const shape of [round, rectangle, round]) {
      const before = pathOf(container)
      rerender(shown(shape))
      const path = pathOf(container)
      expect(path).not.toBe(before)
      expect(path.getAttribute('class')?.split(' ').sort()).toEqual([
        'leaflet-interactive',
        'lf-area',
        'lf-area--highlighted',
        'lf-area--sealed',
        'lf-area--selected',
        'lf-pin--sea',
      ])
      expect(observer.takeRecords().filter((record) => record.target === path)).toEqual([])
    }
    observer.disconnect()
  })

  it('toggles its state classes on the same path, without drawing it again', () => {
    const { container, rerender } = render(onMap(area()))
    const path = pathOf(container)
    rerender(onMap(area({ highlighted: true })))
    expect(pathOf(container)).toBe(path)
    expect(path).toHaveClass('lf-area--highlighted')
    rerender(onMap(area({ selected: true, sealed: true })))
    expect(path).not.toHaveClass('lf-area--highlighted')
    expect(path).toHaveClass(
      'lf-area',
      'lf-pin--ink',
      'lf-area--selected',
      'lf-area--sealed',
      'leaflet-interactive',
    )
    rerender(onMap(area()))
    expect(path.getAttribute('class')?.split(' ').sort()).toEqual([
      'leaflet-interactive',
      'lf-area',
      'lf-pin--ink',
    ])
  })

  it('keeps its layers when a refetch hands back the same shape', () => {
    const setLatLngs = vi.spyOn(L.Polygon.prototype, 'setLatLngs')
    const { rerender } = render(onMap(area()))
    setLatLngs.mockClear()
    rerender(onMap(area({ area: testArea({ shape: { ...rectangle } }) })))
    expect(setLatLngs).not.toHaveBeenCalled()
    rerender(onMap(area({ area: testArea({ shape: { ...rectangle, width: 300 } }) })))
    expect(setLatLngs).toHaveBeenCalledTimes(1)
    setLatLngs.mockRestore()
  })

  it('draws a circle with its radius in base-image pixels', () => {
    const circle = testArea({ shape: { kind: 'circle', x: 1000, y: 500, radius: 64 } })
    const { container } = render(onMap(area({ area: circle })))
    // At the native zoom one image pixel is one screen pixel: two arcs of radius 64.
    expect(pathOf(container).getAttribute('d')).toContain('a64,64 0 1,0 128,0')
  })

  it('puts a label chip in its own pane: a button named by the label and its kind, sized by its content', () => {
    const { container, getByRole } = render(onMap(area()))
    const chip = chipOf(container)
    // Not to be taken for a pin with the same label.
    expect(getByRole('button', { name: 'The Grimwood, area' })).toBe(chip)
    expect(chip.style.width).toBe('')
    expect(chip.style.height).toBe('')
    expect(chip.style.marginLeft).toBe('')
    const label = chip.querySelector('.lf-area-label')
    expect(label).not.toHaveAttribute('style')
    expect(label).toHaveClass('lf-pin--ink')
  })

  it('is still named when its label is hidden', () => {
    const { container, getByRole } = render(onMap(area({ area: testArea({ showLabel: false }) })))
    expect(getByRole('button', { name: 'The Grimwood, area' })).toBe(chipOf(container))
    expect(chipOf(container).querySelector('.lf-area-label')).toHaveClass('lf-area-label--compact')
    expect(container.querySelector('.lf-area-label__text')).toBeNull()
  })

  it('says when not every player can see it, and is a toggle only when selection applies', () => {
    const { container, rerender } = render(onMap(area({ sealed: true })))
    const chip = chipOf(container)
    expect(chip).toHaveAccessibleName('The Grimwood, not every player can see this area')
    expect(chip).not.toHaveAttribute('aria-pressed')
    rerender(onMap(area({ selected: false })))
    expect(chip).toHaveAttribute('aria-pressed', 'false')
    expect(chip).toHaveAccessibleName('The Grimwood, area')
    rerender(onMap(area({ selected: true })))
    expect(chip).toHaveAttribute('aria-pressed', 'true')
  })

  it('activates on a click on its fill, at the point clicked, and the map doesn’t see the click', () => {
    const onActivate = vi.fn()
    const onMapClick = vi.fn()
    const { container } = render(onMap(area({ onActivate }), onMapClick))
    fireEvent.click(pathOf(container), { clientX: 400, clientY: 300 })
    expect(onActivate).toHaveBeenCalledTimes(1)
    const [shown, at] = onActivate.mock.calls[0] as Parameters<NonNullable<MapAreaProps['onActivate']>>
    expect(shown.id).toBe('grimwood')
    expect(at.focus).toBe(chipOf(container))
    expect(at.anchor).not.toBe(at.focus)
    const box = at.anchor.getBoundingClientRect()
    expect(Number.isFinite(box.x) && Number.isFinite(box.y)).toBe(true)
    expect(onMapClick).not.toHaveBeenCalled()
  })

  it('activates from its label chip by click, Enter or Space', () => {
    const onActivate = vi.fn()
    const { container } = render(onMap(area({ onActivate })))
    const chip = chipOf(container)
    fireEvent.click(chip)
    // Handled, so Space doesn't also scroll the page (`false`: the default was prevented).
    expect(fireEvent.keyDown(chip, { key: 'Enter' })).toBe(false)
    expect(fireEvent.keyDown(chip, { key: ' ' })).toBe(false)
    expect(fireEvent.keyDown(chip, { key: 'a' })).toBe(true)
    expect(onActivate).toHaveBeenCalledTimes(3)
    for (const [, at] of onActivate.mock.calls as Parameters<NonNullable<MapAreaProps['onActivate']>>[]) {
      expect(at.anchor).toBe(chip)
      expect(at.focus).toBe(chip)
    }
  })

  it('lets clicks on its fill through to the map when not interactive (the editor)', () => {
    const onActivate = vi.fn()
    const onMapClick = vi.fn()
    const { container } = render(onMap(area({ interactive: false, onActivate }), onMapClick))
    const path = pathOf(container)
    expect(path).not.toHaveClass('leaflet-interactive')
    fireEvent.click(path, { clientX: 400, clientY: 300 })
    expect(onActivate).not.toHaveBeenCalled()
    expect(onMapClick).toHaveBeenCalledTimes(1)
    // Its chip still activates it.
    fireEvent.click(chipOf(container))
    expect(onActivate).toHaveBeenCalledTimes(1)
  })

  it('reports hovering its label chip, not its fill', () => {
    const onHover = vi.fn()
    const { container } = render(onMap(area({ onHover })))
    fireEvent.mouseOver(pathOf(container))
    expect(onHover).not.toHaveBeenCalled()
    const chip = chipOf(container)
    fireEvent.mouseOver(chip)
    expect(onHover).toHaveBeenLastCalledWith(expect.objectContaining({ id: 'grimwood' }), chip)
    fireEvent.mouseOut(chip)
    expect(onHover).toHaveBeenLastCalledWith(expect.objectContaining({ id: 'grimwood' }), null)
  })
})

describe('several areas', () => {
  const big = testArea({
    id: 'big',
    label: 'Kingdom',
    shape: { kind: 'rectangle', x: 0, y: 0, width: 2000, height: 1000 },
  })
  const small = testArea({
    id: 'small',
    label: 'Town',
    shape: { kind: 'circle', x: 1000, y: 500, radius: 40 },
  })
  const drawn = (container: HTMLElement) =>
    [...container.querySelectorAll('.leaflet-overlay-pane path')].map((path) =>
      path.classList.contains('lf-pin--wax') ? 'big' : 'small',
    )
  /** The label chips in the order the keyboard reaches them. */
  const chips = (container: HTMLElement) =>
    [...container.querySelectorAll('.leaflet-lfAreaLabels-pane .lf-area-label')].map((label) =>
      label.getAttribute('data-area-id'),
    )
  const chipFor = (container: HTMLElement, id: string) => {
    const chip = container
      .querySelector(`[data-area-id="${id}"]`)
      ?.closest<HTMLElement>('.leaflet-marker-icon')
    if (!chip) throw new Error(`no chip for ${id}`)
    return chip
  }

  function both(areas: AreaView[]) {
    const stack = stackKey(areas)
    return onMap(
      areas.map((shown) => (
        <MapArea
          key={shown.id}
          area={shown.id === 'big' ? { ...shown, color: 'wax' } : shown}
          space={space}
          stack={stack}
        />
      )),
    )
  }

  it('keep the order they are rendered in after one comes back', () => {
    const { container, rerender } = render(both([big, small]))
    expect(drawn(container)).toEqual(['big', 'small'])
    rerender(both([small]))
    expect(drawn(container)).toEqual(['small'])
    // The kingdom is added again last, yet stays under the town, and its chip comes first.
    rerender(both([big, small]))
    expect(drawn(container)).toEqual(['big', 'small'])
    expect(chips(container)).toEqual(['big', 'small'])
  })

  it('keep their order when one is rebuilt as another kind of shape', () => {
    const round = { ...big, shape: { kind: 'circle', x: 1000, y: 500, radius: 500 } satisfies AreaShape }
    const { container, rerender } = render(both([big, small]))
    // The kingdom's new path is added last, yet stays under the town.
    rerender(both([round, small]))
    expect(drawn(container)).toEqual(['big', 'small'])
    rerender(both([big, small]))
    expect(drawn(container)).toEqual(['big', 'small'])
    expect(chips(container)).toEqual(['big', 'small'])
  })

  it('keep the keyboard on a chip they move', () => {
    const { container, rerender } = render(both([small]))
    const town = chipFor(container, 'small')
    town.focus()
    // The kingdom comes back first, so the town's chip moves after it.
    rerender(both([big, small]))
    expect(chips(container)).toEqual(['big', 'small'])
    expect(town).toHaveFocus()
  })
})
