import { act, renderHook } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { keep, keepAreas } from './fixtures'
import { useMapViewer } from './useMapViewer'

function render(pinId: string | null, map = keep(), areaId: string | null = null) {
  return renderHook(({ pin, area }) => useMapViewer(map, pin, area), {
    initialProps: { pin: pinId, area: areaId },
  })
}

const withAreas = () => keep({ areas: keepAreas() })

function pinOf(id: string) {
  const found = keep().pins?.find((pin) => pin.id === id)
  if (!found) throw new Error(`fixture pin ${id} missing`)
  return found
}

function areaOf(id: string) {
  const found = keepAreas().find((area) => area.id === id)
  if (!found) throw new Error(`fixture area ${id} missing`)
  return found
}

describe('the map viewer state', () => {
  it('opens with the legend’s defaults and nothing highlighted', () => {
    const { result } = render(null)
    expect(result.current.legend.floorId).toBe('cellar')
    expect([...result.current.legend.groupIds]).toEqual(['towns'])
    expect(result.current.highlight).toBeNull()
    expect(result.current.focus).toBeNull()
    expect(result.current.centre).toBeNull()
  })

  it('opens a deep link on its pin: its floor, its group on, highlighted and centred', () => {
    const { result } = render('whisper')
    expect(result.current.legend.floorId).toBe('cellar')
    expect([...result.current.legend.groupIds].sort()).toEqual(['rumours', 'towns'])
    expect(result.current.highlight).toBe('pin:whisper')
    expect(result.current.focus).toEqual({ x: 640, y: 480, zoom: 0 })
  })

  it('switches to the base image for a deep-linked pin there', () => {
    const { result } = render('gate')
    expect(result.current.legend.floorId).toBeNull()
    expect(result.current.highlight).toBe('pin:gate')
  })

  it('ignores an unknown or hidden pin silently', () => {
    const { result } = render('not-for-you')
    expect(result.current.legend.floorId).toBe('cellar')
    expect(result.current.highlight).toBeNull()
    expect(result.current.focus).toBeNull()
  })

  it('follows a new deep link to the same map', () => {
    const { result, rerender } = render(null)
    rerender({ pin: 'gate', area: null })
    expect(result.current.legend.floorId).toBeNull()
    expect(result.current.highlight).toBe('pin:gate')
    expect(result.current.focus).toEqual({ x: 100, y: 200, zoom: 0 })
  })

  it('shows a pin chosen in the search and asks to centre on it, every time', () => {
    const { result } = render(null)
    const whisper = pinOf('whisper')
    act(() => result.current.setGroup('towns', false))
    act(() => result.current.setFloor(null))
    act(() => result.current.choose({ kind: 'pin', pin: whisper }))
    expect(result.current.legend.floorId).toBe('cellar')
    expect([...result.current.legend.groupIds]).toEqual(['rumours'])
    expect(result.current.highlight).toBe('pin:whisper')
    const first = result.current.centre
    expect(first).toEqual({ x: 640, y: 480 })

    act(() => result.current.choose({ kind: 'pin', pin: whisper }))
    expect(result.current.centre).toEqual(first)
    expect(result.current.centre).not.toBe(first)
  })

  it('switches floors, overlays and groups', () => {
    const { result } = render(null)
    act(() => result.current.setFloor(null))
    act(() => result.current.setOverlay('roads', true))
    act(() => result.current.setOverlay('borders', false))
    act(() => result.current.setGroup('rumours', true))
    expect(result.current.legend.floorId).toBeNull()
    expect([...result.current.legend.overlayIds]).toEqual(['roads'])
    expect([...result.current.legend.groupIds].sort()).toEqual(['rumours', 'towns'])
  })
})

describe('areas in the map viewer state (ADR-135)', () => {
  it('opens an area deep link fitted to its box, on its floor with its group on, highlighted', () => {
    const { result } = render(null, withAreas(), 'haunt')
    expect(result.current.legend.floorId).toBe('cellar')
    expect([...result.current.legend.groupIds].sort()).toEqual(['rumours', 'towns'])
    expect(result.current.highlight).toBe('area:haunt')
    expect(result.current.focus).toEqual({ box: { minX: 1100, minY: 400, maxX: 1300, maxY: 600 } })
  })

  it('lets a visible pin win over an area', () => {
    const { result } = render('gate', withAreas(), 'haunt')
    expect(result.current.highlight).toBe('pin:gate')
    expect(result.current.focus).toEqual({ x: 100, y: 200, zoom: 0 })
    expect(result.current.legend.floorId).toBeNull()
  })

  it('takes the area when the pin is hidden or unknown', () => {
    const { result } = render('not-for-you', withAreas(), 'market')
    expect(result.current.highlight).toBe('area:market')
    expect(result.current.legend.floorId).toBeNull()
  })

  it('ignores an unknown or hidden area silently', () => {
    const { result } = render(null, withAreas(), 'not-for-you')
    expect(result.current.legend.floorId).toBe('cellar')
    expect(result.current.highlight).toBeNull()
    expect(result.current.focus).toBeNull()
  })

  it('follows a new area deep link to the same map', () => {
    const { result, rerender } = render(null, withAreas())
    rerender({ pin: null, area: 'market' })
    expect(result.current.legend.floorId).toBeNull()
    expect(result.current.highlight).toBe('area:market')
    expect(result.current.focus).toEqual({ box: { minX: 600, minY: 400, maxX: 900, maxY: 600 } })
  })

  it('shows an area chosen in the search and asks to fit it, every time', () => {
    const { result } = render(null, withAreas())
    const market = areaOf('market')
    act(() => result.current.setGroup('towns', false))
    act(() => result.current.choose({ kind: 'area', area: market }))
    expect(result.current.legend.floorId).toBeNull()
    expect([...result.current.legend.groupIds]).toEqual(['towns'])
    expect(result.current.highlight).toBe('area:market')
    const first = result.current.centre
    expect(first).toEqual({ box: { minX: 600, minY: 400, maxX: 900, maxY: 600 } })

    act(() => result.current.choose({ kind: 'area', area: market }))
    expect(result.current.centre).toEqual(first)
    expect(result.current.centre).not.toBe(first)
  })
})
