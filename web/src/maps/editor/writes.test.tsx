import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { describe, expect, it } from 'vitest'

import { mapKeys, type MapView } from '@/api/maps'
import type { ViewerScope } from '@/api/viewer'

import { dmScope, testMap } from './testing'
import { useMapWrites } from './writes'

const asMira: ViewerScope = {
  key: 'as:mira',
  headers: { 'X-View-As': 'mira' },
  isDm: false,
  viewingAs: 'mira',
}

describe('useMapWrites', () => {
  it('files a reply under the viewer its write was sent as, not one switched to meanwhile', async () => {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    )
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
