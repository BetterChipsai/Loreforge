import { useCallback, useEffect, useRef, useState } from 'react'

import { randomId } from '@/lib/uuid'

import { forgetRagConversation, type RagTurn, sendRagMessage } from './api/client'

/**
 * The conversation id, chosen here and kept per browser tab, so a reload goes on with the same
 * conversation (the service keeps its history for a while). `randomId` also works over plain http,
 * where `crypto.randomUUID` doesn't exist.
 */
export const CONVERSATION_KEY = 'loreforge.rag.conversation'
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

function store(id: string): void {
  try {
    sessionStorage.setItem(CONVERSATION_KEY, id)
  } catch {
    // Storage may be unavailable (private mode): the conversation then lasts as long as the page.
  }
}

function storedConversation(): string {
  try {
    const id = sessionStorage.getItem(CONVERSATION_KEY)
    if (id && UUID.test(id)) return id
  } catch {
    // As above.
  }
  const id = randomId()
  store(id)
  return id
}

export type ChatEntry =
  | { id: number; kind: 'question'; text: string }
  | { id: number; kind: 'turn'; turn: RagTurn }
  | { id: number; kind: 'error'; error: unknown }
  | { id: number; kind: 'cancelled' }

type WithoutId<T> = T extends unknown ? Omit<T, 'id'> : never
type NewEntry = WithoutId<ChatEntry>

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

/** A conversation with the library. One answer at a time; the history lives as long as the page. */
export function useChat(): Chat {
  const [conversation, setConversation] = useState(storedConversation)
  const [entries, setEntries] = useState<ChatEntry[]>([])
  const [pendingSince, setPendingSince] = useState<number | null>(null)
  const request = useRef<AbortController | null>(null)
  const nextId = useRef(0)

  // Leaving the page stops waiting: nobody would see the answer.
  useEffect(() => () => request.current?.abort(), [])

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
    const id = randomId()
    store(id)
    setConversation(id)
    // Forgetting is a courtesy: the service drops old conversations by itself.
    void forgetRagConversation(conversation).catch(() => undefined)
  }, [conversation])

  return { entries, pendingSince, send, cancel, reset }
}
