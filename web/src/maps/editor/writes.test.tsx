import '@/i18n'

import { QueryClient, QueryClientProvider, useQuery } from '@tanstack/react-query'
import { act, renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it } from 'vitest'

import { ApiRequestError } from '@/api/client'
import { mapKeys, mapQuery, type MapView } from '@/api/maps'
import type { ViewerScope } from '@/api/viewer'

import { withPinMoved } from './editorModel'
import { dmScope, testMap, testPin } from './testing'
import { type MapWrite, useMapWrites, useSerialWrite, type WriteResult } from './writes'

const asMira: ViewerScope = {
  key: 'as:mira',
  headers: { 'X-View-As': 'mira' },
  isDm: false,
  viewingAs: 'mira',
}

function setup() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  )
  return { client, wrapper }
}

/** A request the test answers (or refuses) when it likes. */
function deferred<T>() {
  let resolve: (value: T) => void = () => undefined
  let reject: (error: unknown) => void = () => undefined
  const promise = new Promise<T>((yes, no) => {
    resolve = yes
    reject = no
  })
  return { promise, resolve, reject }
}

/** Lets the replies' promise chains run. */
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)))

describe('useMapWrites', () => {
  it('files a reply under the viewer its write was sent as, not one switched to meanwhile', async () => {
    const { client, wrapper } = setup()
    const { result, rerender } = renderHook(({ scope }) => useMapWrites(scope), {
      wrapper,
      initialProps: { scope: dmScope },
    })
    let answer: (map: MapView) => void = () => {}
    let written: Promise<unknown> = Promise.resolve()
    // Called as `send`: the lint rule against `document.write` matches any `.write(` call.
    const { write: send } = result.current
    act(() => {
      written = send(
        () => new Promise<MapView>((resolve) => (answer = resolve)),
        (reply) => reply,
      )
    })

    rerender({ scope: asMira })
    const reply = testMap({ title: 'Saved' })
    await act(async () => {
      answer(reply)
      await written
    })
    expect(client.getQueryData(mapKeys.map(dmScope, reply.id))).toEqual(reply)
    expect(client.getQueryData(mapKeys.map(asMira, reply.id))).toBeUndefined()
  })
})

describe('holds', () => {
  const map = testMap({ pins: [testPin('a')] })
  const moved = (current: MapView) => withPinMoved(current, 'a', 5, 6)
  const xOf = (view: MapView | undefined) => view?.pins?.find((pin) => pin.id === 'a')?.x

  /** The editor's read of the map: the cache, with the holds applied by the query's `select`. */
  function useHeldMap() {
    const writes = useMapWrites(dmScope)
    const shown = useQuery({ ...mapQuery(dmScope, map.id), enabled: false, select: writes.held })
    return { writes, shown: shown.data }
  }

  it('shows a held change where the map is read, over whatever a read of the map says', async () => {
    const { client, wrapper } = setup()
    client.setQueryData(mapKeys.map(dmScope, map.id), map)
    const { result } = renderHook(useHeldMap, { wrapper })
    expect(result.current.shown).toBe(map)

    let release: () => void = () => undefined
    act(() => {
      release = result.current.writes.hold(moved)
    })
    expect(xOf(result.current.shown)).toBe(5)
    // The cache keeps what the server said.
    expect(xOf(client.getQueryData(mapKeys.map(dmScope, map.id)))).toBe(100)

    // A read that answers meanwhile (a poll, a refetch on focus) doesn't put the pin back.
    act(() => {
      client.setQueryData(mapKeys.map(dmScope, map.id), testMap({ title: 'Read', pins: [testPin('a')] }))
    })
    // TanStack tells its observers on the next tick.
    await settle()
    expect(result.current.shown?.title).toBe('Read')
    expect(xOf(result.current.shown)).toBe(5)

    act(() => release())
    expect(xOf(result.current.shown)).toBe(100)
  })

  it('applies holds oldest first, and releases each once', () => {
    const { wrapper } = setup()
    const { result } = renderHook(() => useMapWrites(dmScope), { wrapper })
    const releases: (() => void)[] = []
    act(() => {
      releases.push(result.current.hold((current) => withPinMoved(current, 'a', 1, 1)))
      releases.push(result.current.hold((current) => withPinMoved(current, 'a', 2, 2)))
    })
    expect(xOf(result.current.held(map))).toBe(2)
    act(() => {
      releases[1]?.()
      releases[1]?.()
    })
    expect(xOf(result.current.held(map))).toBe(1)
    act(() => releases[0]?.())
    expect(result.current.held(map)).toBe(map)
  })

  it('releases a hold in `finally` when its write is refused, showing the map as it was', async () => {
    const { client, wrapper } = setup()
    client.setQueryData(mapKeys.map(dmScope, map.id), map)
    const { result } = renderHook(useHeldMap, { wrapper })
    const request = deferred<MapView>()
    let outcome: Promise<WriteResult<MapView>> = Promise.resolve({ ok: true, reply: map })
    act(() => {
      const release = result.current.writes.hold(moved)
      const { write: send } = result.current.writes
      outcome = (async () => {
        try {
          return await send(
            () => request.promise,
            (reply) => reply,
          )
        } finally {
          release()
        }
      })()
    })
    expect(xOf(result.current.shown)).toBe(5)

    await act(async () => {
      request.reject(new ApiRequestError(422, 'invalid_position', 'bad', 'x'))
      await outcome
    })
    expect((await outcome).ok).toBe(false)
    expect(result.current.shown).toEqual(map)
    expect(client.getQueryData(mapKeys.map(dmScope, map.id))).toBe(map)
    expect(result.current.writes.state).toMatchObject({ kind: 'error' })
  })

  it('shows the reply of a write once its hold is released', async () => {
    const { client, wrapper } = setup()
    client.setQueryData(mapKeys.map(dmScope, map.id), map)
    const { result } = renderHook(useHeldMap, { wrapper })
    const request = deferred<MapView>()
    let outcome: Promise<unknown> = Promise.resolve()
    act(() => {
      const release = result.current.writes.hold(moved)
      const { write: send } = result.current.writes
      outcome = send(
        () => request.promise,
        (reply) => reply,
      ).finally(release)
    })
    // The server keeps the pin on whole pixels of its own choosing.
    const reply = withPinMoved(map, 'a', 7, 6)
    await act(async () => {
      request.resolve(reply)
      await outcome
    })
    expect(xOf(result.current.shown)).toBe(7)
  })
})

describe('useSerialWrite', () => {
  /** A serial queue over the editor's writes, as a panel or the canvas makes one. */
  function useQueue() {
    const writes = useMapWrites(dmScope)
    return useSerialWrite(writes.write)
  }

  it('sends writes one at a time, in the order they were made', async () => {
    const { client, wrapper } = setup()
    const { result } = renderHook(useQueue, { wrapper })
    const first = deferred<MapView>()
    const second = deferred<MapView>()
    const sent: string[] = []
    let outcomes: Promise<WriteResult<MapView>>[] = []
    act(() => {
      const queued: MapWrite = result.current
      outcomes = [
        queued(
          () => {
            sent.push('first')
            return first.promise
          },
          (reply) => reply,
        ),
        queued(
          () => {
            sent.push('second')
            return second.promise
          },
          (reply) => reply,
        ),
      ]
    })
    await settle()
    // The second waits for the first's reply.
    expect(sent).toEqual(['first'])

    await act(async () => {
      first.resolve(testMap({ title: 'First' }))
      await outcomes[0]
    })
    await settle()
    expect(sent).toEqual(['first', 'second'])
    await act(async () => {
      second.resolve(testMap({ title: 'Second' }))
      await outcomes[1]
    })
    // The newer reply is the one cached.
    expect(client.getQueryData<MapView>(mapKeys.map(dmScope, 'map'))?.title).toBe('Second')
  })

  it('goes on after a write is refused, or throws before it is sent', async () => {
    const { wrapper } = setup()
    const { result } = renderHook(useQueue, { wrapper })
    let outcomes: Promise<WriteResult<MapView>>[] = []
    act(() => {
      const queued: MapWrite = result.current
      outcomes = [
        queued(
          () => Promise.reject(new ApiRequestError(0, 'network', 'down')),
          (reply: MapView) => reply,
        ),
        queued(
          () => {
            throw new ApiRequestError(0, 'network', 'down')
          },
          (reply: MapView) => reply,
        ),
        queued(
          () => Promise.resolve(testMap()),
          (reply) => reply,
        ),
      ]
    })
    const [refused, thrown, sent] = await act(async () => Promise.all(outcomes))
    expect(refused?.ok).toBe(false)
    expect(thrown?.ok).toBe(false)
    expect(sent?.ok).toBe(true)
  })

  it('uses a queue it is handed as it is, so a panel on the editor’s queue keeps its place in it', async () => {
    const { wrapper } = setup()
    // The editor's queue, and a panel's queue made over it, as MapEditor hands it to a panel.
    const { result } = renderHook(
      () => {
        const canvas = useQueue()
        const panel = useSerialWrite(canvas)
        return { canvas, panel }
      },
      { wrapper },
    )
    expect(result.current.panel).toBe(result.current.canvas)
    const label = deferred<MapView>()
    const sent: string[] = []
    const send = (queued: MapWrite, name: string, reply: Promise<MapView>) =>
      queued(
        () => {
          sent.push(name)
          return reply
        },
        (map) => map,
      )
    let outcomes: Promise<WriteResult<MapView>>[] = []
    act(() => {
      const { canvas, panel } = result.current
      outcomes = [
        send(panel, 'panel: label', label.promise),
        send(panel, 'panel: position', Promise.resolve(testMap())),
        send(canvas, 'canvas: drag', Promise.resolve(testMap())),
      ]
    })
    await act(async () => {
      label.resolve(testMap())
      await Promise.all(outcomes)
    })
    // In the order they were made: a drag made after the typed position never lands before it.
    expect(sent).toEqual(['panel: label', 'panel: position', 'canvas: drag'])
  })
})
