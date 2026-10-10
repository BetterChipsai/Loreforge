import { useQueryClient } from '@tanstack/react-query'
import { useCallback, useEffect, useRef, useState } from 'react'

import { meQueryOptions } from '@/api/session'
import { randomId } from '@/lib/uuid'

import { forgetRagConversation, type RagTurn, sendRagMessage } from './api/client'
import {
  clearTranscript,
  CONVERSATION_KEY,
  forgetRagTab,
  loadTranscript,
  OWNER_KEY,
  readStored,
  saveTranscript,
  type StoredEntry,
  writeStored,
} from './transcript'

export { CONVERSATION_KEY } from './transcript'

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

/**
 * The conversation id, chosen here and kept per browser tab, so a reload goes on with the same
 * conversation (the service keeps its history for a while). It belongs to the signed-in account:
 * what another account left in this tab (a session that ended without signing out here) is
 * forgotten first. `randomId` also works over plain http, where `crypto.randomUUID` doesn't exist.
 */
function tabConversation(owner: string | null): string {
  const previous = readStored(OWNER_KEY)
  if (previous !== null && previous !== owner) forgetRagTab()
  if (owner) writeStored(OWNER_KEY, owner)
  const id = readStored(CONVERSATION_KEY)
  if (id && UUID.test(id)) return id
  const fresh = randomId()
  writeStored(CONVERSATION_KEY, fresh)
  return fresh
}

export type ChatEntry =
  | { id: number; kind: 'question'; text: string }
  | { id: number; kind: 'turn'; turn: RagTurn }
  | { id: number; kind: 'error'; error: unknown }
  | { id: number; kind: 'cancelled' }

type WithoutId<T> = T extends unknown ? Omit<T, 'id'> : never
type NewEntry = WithoutId<ChatEntry>

/** What of the transcript is remembered: everything but errors. */
function storable(entries: readonly ChatEntry[]): StoredEntry[] {
  return entries.flatMap((entry): StoredEntry[] => {
    switch (entry.kind) {
      case 'question':
        return [{ kind: 'question', text: entry.text }]
      case 'turn':
        return [{ kind: 'turn', turn: entry.turn }]
      case 'cancelled':
        return [{ kind: 'cancelled' }]
      case 'error':
        return []
    }
  })
}

export interface Chat {
  entries: readonly ChatEntry[]
  /** When the answer being written was asked for (ms), or `null`. */
  pendingSince: number | null
  /** Asks something; the transcript shows `label` (a button's wording) instead, if given. */
  send: (message: string, label?: string) => Promise<void>
  /** Stops waiting for the answer (the service may still finish writing it). */
  cancel: () => void
  /** Forgets the conversation, here and on the server, and starts a new one. */
  reset: () => void
}

/**
 * A conversation with the library. One answer at a time. What it shows is remembered in this tab
 * (`transcript.ts`), so it is still there after leaving the page or reloading.
 */
export function useChat(): Chat {
  const queryClient = useQueryClient()
  const [start] = useState(() => {
    const me = queryClient.getQueryData(meQueryOptions.queryKey)
    const conversation = tabConversation(me?.id ?? null)
    return { conversation, entries: loadTranscript(conversation) }
  })
  const [conversation, setConversation] = useState(start.conversation)
  const [entries, setEntries] = useState<ChatEntry[]>(() =>
    start.entries.map((entry, id): ChatEntry => ({ ...entry, id })),
  )
  const [pendingSince, setPendingSince] = useState<number | null>(null)
  const request = useRef<AbortController | null>(null)
  const nextId = useRef(start.entries.length)

  // Leaving the page stops waiting: nobody would see the answer.
  useEffect(() => () => request.current?.abort(), [])

  useEffect(() => saveTranscript(conversation, storable(entries)), [conversation, entries])

  const append = useCallback((entry: NewEntry) => {
    const id = nextId.current++
    setEntries((list) => [...list, { ...entry, id }])
  }, [])

  const send = useCallback(
    async (message: string, label?: string) => {
      const text = message.trim()
      if (request.current || !text) return
      const controller = new AbortController()
      request.current = controller
      append({ kind: 'question', text: label ?? text })
      setPendingSince(Date.now())
      try {
        const turn = await sendRagMessage(conversation, text, controller.signal)
        if (request.current === controller) append({ kind: 'turn', turn })
      } catch (error) {
        // A new chat replaced this one: its question is gone, and so is the answer.
        if (request.current !== controller) return
        append(controller.signal.aborted ? { kind: 'cancelled' } : { kind: 'error', error })
      } finally {
        if (request.current === controller) {
          request.current = null
          setPendingSince(null)
        }
      }
    },
    [append, conversation],
  )

  const cancel = useCallback(() => request.current?.abort(), [])

  const reset = useCallback(() => {
    const running = request.current
    request.current = null
    running?.abort()
    setPendingSince(null)
    setEntries([])
    clearTranscript(conversation)
    const id = randomId()
    writeStored(CONVERSATION_KEY, id)
    setConversation(id)
    // Forgetting is a courtesy: the service drops old conversations by itself.
    void forgetRagConversation(conversation).catch(() => undefined)
  }, [conversation])

  return { entries, pendingSince, send, cancel, reset }
}
