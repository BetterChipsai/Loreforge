import { describe, expect, it } from 'vitest'

import { area, keep, keepAreas, pin } from './fixtures'
import { findArea, findPin, partTarget, wayBack } from './navigation'

const page = { id: 'p1', title: 'Crypt of Ash', slug: 'crypt-of-ash', kind: 'site' as const }

describe('activating a pin (SPEC §8)', () => {
  it('opens the linked page when the viewer can see it, even if a map is linked too', () => {
    const linked = pin({ id: 'a', label: 'A', linkPage: page, linkMap: { id: 'm2', title: 'Crypt' } })
    expect(partTarget(linked, 'm1')).toEqual({
      kind: 'page',
      href: { to: '/p/$pageId/{-$slug}', params: { pageId: 'p1', slug: 'crypt-of-ash' } },
    })
  })

  it('drills down into the linked map, remembering the way back', () => {
    const linked = pin({ id: 'a', label: 'A', linkMap: { id: 'm2', title: 'Crypt' } })
    expect(partTarget(linked, 'm1')).toEqual({
      kind: 'map',
      href: { to: '/maps/$mapId', params: { mapId: 'm2' }, search: { from: 'm1' } },
    })
  })

  it('shows the pin’s own label and description otherwise', () => {
    expect(partTarget(pin({ id: 'a', label: 'A' }), 'm1')).toEqual({ kind: 'popover' })
  })
})

describe('activating an area (ADR-135)', () => {
  it('behaves like a pin: the page, else the map, else its own popover', () => {
    const both = area({ id: 'a', label: 'A', linkPage: page, linkMap: { id: 'm2', title: 'Crypt' } })
    expect(partTarget(both, 'm1').kind).toBe('page')
    expect(partTarget(area({ id: 'a', label: 'A', linkMap: { id: 'm2', title: 'Crypt' } }), 'm1')).toEqual({
      kind: 'map',
      href: { to: '/maps/$mapId', params: { mapId: 'm2' }, search: { from: 'm1' } },
    })
    expect(partTarget(area({ id: 'a', label: 'A' }), 'm1')).toEqual({ kind: 'popover' })
  })
})

describe('the way back', () => {
  it('leads to the map a drill-down came from', () => {
    expect(wayBack(keep(), { id: 'm0', title: 'The Vale' })).toEqual({
      kind: 'map',
      title: 'The Vale',
      href: { to: '/maps/$mapId', params: { mapId: 'm0' }, search: {} },
    })
  })

  it('leads to the depicted page without one, or when it is the same map', () => {
    const toPage = {
      kind: 'page',
      title: 'Ravenhold',
      href: { to: '/p/$pageId/{-$slug}', params: { pageId: 'site-1', slug: 'ravenhold' } },
    }
    expect(wayBack(keep(), null)).toEqual(toPage)
    expect(wayBack(keep(), { id: 'm1', title: 'Ravenhold keep' })).toEqual(toPage)
  })

  it('leads to all maps when the map depicts nothing the viewer can see', () => {
    expect(wayBack(keep({ depicts: null }), null)).toEqual({ kind: 'maps' })
  })
})

describe('deep links', () => {
  it('finds a pin the viewer has, and ignores unknown or hidden ones', () => {
    expect(findPin(keep(), 'crypt')?.label).toBe('Crypt')
    expect(findPin(keep(), 'hidden-pin')).toBeUndefined()
    expect(findPin(keep(), null)).toBeUndefined()
    expect(findPin(keep({ pins: [] }), 'crypt')).toBeUndefined()
  })

  it('finds an area the viewer has, and ignores unknown or hidden ones', () => {
    const map = keep({ areas: keepAreas() })
    expect(findArea(map, 'market')?.label).toBe('Market square')
    expect(findArea(map, 'hidden-area')).toBeUndefined()
    expect(findArea(map, null)).toBeUndefined()
    expect(findArea(keep(), 'market')).toBeUndefined()
  })
})
