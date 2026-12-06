import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

type ChatEvent =
  | { type: 'error'; error: { code: string; message: string } }
  | { type: 'confirm'; id: string; confirm: Record<string, unknown> }

const hoisted = vi.hoisted(() => ({
  sendMessage: vi.fn(),
  stopTurn: vi.fn(),
}))

vi.mock('@/api/assistantStream', () => ({ sendMessage: hoisted.sendMessage }))
vi.mock('@/api/assistant', () => ({
  assistantKeys: {
    conversation: (scope: { key: string }, id: string) => ['assistant', scope.key, id],
    conversations: (scope: { key: string }) => ['assistant', scope.key],
  },
  stopTurn: hoisted.stopTurn,
}))
vi.mock('@/api/viewer', () => ({ useViewerScope: () => ({ key: 'me', headers: {} }) }))

import { useTurn } from './useTurn'

function wrapper({ children }: { children: ReactNode }) {
  return <QueryClientProvider client={new QueryClient()}>{children}</QueryClientProvider>
}

describe('useTurn', () => {
  beforeEach(() => {
    hoisted.sendMessage.mockReset()
    hoisted.stopTurn.mockReset()
  })

  it('shows no network error when the stream ends because the person pressed Stop', async () => {
    let end!: () => void
    const closed = new Promise<void>((resolve) => {
      end = resolve
    })
    hoisted.sendMessage.mockImplementation(async function* (): AsyncGenerator<ChatEvent> {
      await closed
      yield { type: 'error', error: { code: 'network', message: 'The server could not be reached.' } }
    })
    // The server closes the stream before it answers the stop request.
    hoisted.stopTurn.mockImplementation(async () => {
      end()
      await Promise.resolve()
    })
    const { result } = renderHook(() => useTurn(), { wrapper })
    let sent!: Promise<boolean>
    act(() => {
      sent = result.current.send('c1', 'hello')
    })
    await act(async () => {
      await result.current.stop('c1')
      await sent
    })
    expect(result.current.error).toBeNull()
  })

  it('still shows a network error when nobody pressed Stop', async () => {
    hoisted.sendMessage.mockImplementation(async function* (): AsyncGenerator<ChatEvent> {
      await Promise.resolve()
      yield { type: 'error', error: { code: 'network', message: 'The server could not be reached.' } }
    })
    const { result } = renderHook(() => useTurn(), { wrapper })
    await act(async () => {
      await result.current.send('c1', 'hello')
    })
    expect(result.current.error).not.toBeNull()
  })

  it('keeps a confirm event in the live turn', async () => {
    let finish!: () => void
    const gate = new Promise<void>((resolve) => {
      finish = resolve
    })
    hoisted.sendMessage.mockImplementation(async function* (): AsyncGenerator<ChatEvent> {
      yield { type: 'confirm', id: 'a1', confirm: { state: 'pending', description: 'Show it.' } }
      await gate
    })
    const { result } = renderHook(() => useTurn(), { wrapper })
    let sent!: Promise<boolean>
    act(() => {
      sent = result.current.send('c1', 'reveal it')
    })
    await vi.waitFor(() => expect(result.current.live?.confirms).toHaveLength(1))
    expect(result.current.live?.confirms[0]?.id).toBe('a1')
    await act(async () => {
      finish()
      await sent
    })
    expect(result.current.live).toBeNull()
  })
})
