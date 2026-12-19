import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

type ChatEvent =
  | { type: 'error'; error: { code: string; message: string } }
  | { type: 'delta'; text: string }
  | { type: 'confirm'; id: string; confirm: Record<string, unknown> }
  | { type: 'step'; step: Record<string, unknown> }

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
const viewer = vi.hoisted(() => ({ scope: { key: 'me', headers: {} } }))
vi.mock('@/api/viewer', () => ({ useViewerScope: () => viewer.scope }))

import { useTurn } from './useTurn'

function wrapper({ children }: { children: ReactNode }) {
  return <QueryClientProvider client={new QueryClient()}>{children}</QueryClientProvider>
}

describe('useTurn', () => {
  beforeEach(() => {
    hoisted.sendMessage.mockReset()
    hoisted.stopTurn.mockReset()
    viewer.scope = { key: 'me', headers: {} }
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

  it('a step event keeps its card', async () => {
    let finish!: () => void
    const gate = new Promise<void>((resolve) => {
      finish = resolve
    })
    const card = { kind: 'statblock', text: 'Ash Wyrmling' }
    hoisted.sendMessage.mockImplementation(async function* (): AsyncGenerator<ChatEvent> {
      yield { type: 'step', step: { tool: 'lookup_rules', card } }
      await gate
    })
    const { result } = renderHook(() => useTurn(), { wrapper })
    let sent!: Promise<boolean>
    act(() => {
      sent = result.current.send('c1', 'ash wyrmling?')
    })
    await vi.waitFor(() => expect(result.current.live?.steps).toHaveLength(1))
    expect(result.current.live?.steps[0]).toEqual({ tool: 'lookup_rules', card })
    await act(async () => {
      finish()
      await sent
    })
  })

  it('drops the words written before a lookup, as the stored answer does', async () => {
    let finish!: () => void
    const gate = new Promise<void>((resolve) => {
      finish = resolve
    })
    let looked!: () => void
    const lookedUp = new Promise<void>((resolve) => {
      looked = resolve
    })
    hoisted.sendMessage.mockImplementation(async function* (): AsyncGenerator<ChatEvent> {
      yield { type: 'delta', text: 'Searching the wiki…' }
      await lookedUp
      yield { type: 'step', step: { tool: 'search' } }
      yield { type: 'delta', text: 'He is in the drowned hall.' }
      await gate
    })
    const { result } = renderHook(() => useTurn(), { wrapper })
    let sent!: Promise<boolean>
    act(() => {
      sent = result.current.send('c1', 'where is the king?')
    })
    await vi.waitFor(() => expect(result.current.live?.text).toBe('Searching the wiki…'))
    act(() => looked())
    await vi.waitFor(() => expect(result.current.live?.steps).toHaveLength(1))
    await vi.waitFor(() => expect(result.current.live?.text).toBe('He is in the drowned hall.'))
    await act(async () => {
      finish()
      await sent
    })
  })

  it('aborts the stream on a view switch and refreshes the scope the turn was sent as', async () => {
    const client = new QueryClient()
    const invalidate = vi.spyOn(client, 'invalidateQueries')
    const keeper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    )
    let signal!: AbortSignal
    hoisted.sendMessage.mockImplementation(async function* (args: {
      signal: AbortSignal
    }): AsyncGenerator<ChatEvent> {
      signal = args.signal
      await new Promise<void>((resolve) => args.signal.addEventListener('abort', () => resolve()))
      yield* []
    })
    const { result, rerender } = renderHook(() => useTurn(), { wrapper: keeper })
    let sent!: Promise<boolean>
    act(() => {
      sent = result.current.send('c1', 'hello')
    })
    await vi.waitFor(() => expect(result.current.live).not.toBeNull())
    expect(signal.aborted).toBe(false)
    viewer.scope = { key: 'as:p1', headers: { 'X-View-As': 'p1' } }
    rerender()
    expect(signal.aborted).toBe(true)
    await act(async () => {
      await sent
    })
    expect(result.current.live).toBeNull()
    const keys = invalidate.mock.calls.map((call) => JSON.stringify(call[0]?.queryKey))
    expect(keys.length).toBeGreaterThan(0)
    expect(keys.every((key) => key.includes('"me"'))).toBe(true)
    expect(keys.some((key) => key.includes('as:p1'))).toBe(false)
  })
})
