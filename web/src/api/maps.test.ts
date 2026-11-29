import { QueryClient } from '@tanstack/react-query'
import { describe, expect, it } from 'vitest'

import { mapChanged, mapHref, mapKeys, mapSearchSchema, type MapView } from './maps'
import type { ViewerScope } from './viewer'

const dm: ViewerScope = { key: 'dm', headers: {}, isDm: true, viewingAs: null }
const asMira: ViewerScope = {
  key: 'as:mira',
  headers: { 'X-View-As': 'mira' },
  isDm: false,
  viewingAs: 'mira',
}

function map(title: string): MapView {
  return { id: 'm1', universe: { id: 'u1', name: 'The Realm' }, title }
}

describe('mapChanged', () => {
  it('replaces the DM’s copy and has every other viewer’s copy of the map read again', () => {
    const client = new QueryClient()
    client.setQueryData(mapKeys.map(dm, 'm1'), map('Before'))
    client.setQueryData(mapKeys.map(asMira, 'm1'), map('Before, as Mira'))
    client.setQueryData(mapKeys.list(dm, 'u1'), [])

    mapChanged(client, dm, map('After'))

    expect(client.getQueryData(mapKeys.map(dm, 'm1'))).toEqual(map('After'))
    expect(client.getQueryState(mapKeys.map(dm, 'm1'))?.isInvalidated).toBe(false)
    // What Mira sees may have changed too: a view-as check must not show the old projection.
    expect(client.getQueryState(mapKeys.map(asMira, 'm1'))?.isInvalidated).toBe(true)
    expect(client.getQueryState(mapKeys.list(dm, 'u1'))?.isInvalidated).toBe(true)
  })

  it('keeps the reply when a read of the map started earlier answers after it', async () => {
    const client = new QueryClient()
    let answer: (view: MapView) => void = () => undefined
    const reading = client.fetchQuery({
      queryKey: mapKeys.map(dm, 'm1'),
      queryFn: () => new Promise<MapView>((resolve) => (answer = resolve)),
    })

    mapChanged(client, dm, map('After'))
    // The read began before the write, so it carries the map from before.
    answer(map('Before'))
    await reading.catch(() => undefined)

    expect(client.getQueryData(mapKeys.map(dm, 'm1'))).toEqual(map('After'))
  })
})

describe('the map route’s search', () => {
  it('keeps every key a map link carries, and drops anything else', () => {
    const link = mapHref('m1', { pin: 'p1', area: 'a1', from: 'm0' })
    expect(mapSearchSchema.parse({ ...link.search, zoom: '3' })).toEqual({
      pin: 'p1',
      area: 'a1',
      from: 'm0',
    })
    expect(mapSearchSchema.parse(mapHref('m1', { area: 'a1' }).search)).toEqual({ area: 'a1' })
  })
})
