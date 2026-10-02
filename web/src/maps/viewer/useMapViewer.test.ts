import { act, renderHook } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { keep } from './fixtures'
import { useMapViewer } from './useMapViewer'

function render(pinId: string | null, map = keep()) {
  return renderHook(({ pin }) => useMapViewer(map, pin), { initialProps: { pin: pinId } })
}

describe('the map viewer state', () => {
  it('opens with the legend’s defaults and nothing highlighted', () => {
    const { result } = render(null)
    expect(result.current.legend.floorId).toBe('cellar')
    expect([...result.current.legend.groupIds]).toEqual(['towns'])
    expect(result.current.highlightId).toBeNull()
    expect(result.current.focus).toBeNull()
    expect(result.current.centre).toBeNull()
  })

  it('opens a deep link on its pin: its floor, its group on, highlighted and centred', () => {
    const { result } = render('whisper')
    expect(result.current.legend.floorId).toBe('cellar')
    expect([...result.current.legend.groupIds].sort()).toEqual(['rumours', 'towns'])
    expect(result.current.highlightId).toBe('whisper')
    expect(result.current.focus).toEqual({ x: 640, y: 480, zoom: 0 })
  })

  it('switches to the base image for a deep-linked pin there', () => {
    const { result } = render('gate')
    expect(result.current.legend.floorId).toBeNull()
    expect(result.current.highlightId).toBe('gate')
  })

  it('ignores an unknown or hidden pin silently', () => {
    const { result } = render('not-for-you')
    expect(result.current.legend.floorId).toBe('cellar')
    expect(result.current.highlightId).toBeNull()
    expect(result.current.focus).toBeNull()
  })

  it('follows a new deep link to the same map', () => {
    const { result, rerender } = render(null)
    rerender({ pin: 'gate' })
    expect(result.current.legend.floorId).toBeNull()
    expect(result.current.highlightId).toBe('gate')
    expect(result.current.focus).toEqual({ x: 100, y: 200, zoom: 0 })
  })

  it('shows a pin chosen in the search and asks to centre on it, every time', () => {
    const { result } = render(null)
    const whisper = keep().pins?.find((pin) => pin.id === 'whisper')
    if (!whisper) throw new Error('fixture pin missing')
    act(() => result.current.setGroup('towns', false))
    act(() => result.current.setFloor(null))
    act(() => result.current.choose(whisper))
    expect(result.current.legend.floorId).toBe('cellar')
    expect([...result.current.legend.groupIds]).toEqual(['rumours'])
    expect(result.current.highlightId).toBe('whisper')
    const first = result.current.centre
    expect(first).toEqual({ x: 640, y: 480 })

    act(() => result.current.choose(whisper))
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
