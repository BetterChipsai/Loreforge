import { useQueryClient } from '@tanstack/react-query'
import { useCallback, useEffect, useRef, useState } from 'react'

import { assistantKeys, type ChatStep, type ConfirmView, stopTurn } from '@/api/assistant'
import { sendMessage } from '@/api/assistantStream'
import { ApiRequestError } from '@/api/client'
import { useViewerScope } from '@/api/viewer'

/** The answer being written right now, as this tab reads it from the stream. */
export interface LiveTurn {
  conversationId: string
  userText: string
  /** The last stored message when the turn was sent (null for an empty chat). */
  afterId: string | null
  /** Place in the queue (1 = next) until the model starts; null afterwards. */
  position: number | null
  steps: ChatStep[]
  /** Changes waiting for the DM's click, as the stream announced them. */
  confirms: Array<{ id: string; confirm: ConfirmView }>
  text: string
}

/**
 * One streamed turn at a time. The live turn is only an overlay: when the stream ends, the
 * conversation is read again and the stored messages replace it. Closing the stream (leaving the
 * page, switching the view) doesn't stop the answer on the server; Stop does.
 */
export function useTurn() {
  const queryClient = useQueryClient()
  const scope = useViewerScope()
  const [live, setLive] = useState<LiveTurn | null>(null)
  const [error, setError] = useState<unknown>(null)
  const controller = useRef<AbortController | null>(null)
  // Conversations whose answer the person has just stopped: the server may close the stream before
  // it says anything when nothing was written yet, and that is no network failure.
  const stopping = useRef(new Set<string>())

  // A different view, or leaving the page, closes the stream.
  useEffect(() => {
    return () => controller.current?.abort()
  }, [scope.key])

  const refresh = useCallback(
    async (sentAs: { key: string }, id: string) => {
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: assistantKeys.conversation(sentAs, id) }),
        queryClient.invalidateQueries({ queryKey: assistantKeys.conversations(sentAs) }),
      ])
    },
    [queryClient],
  )

  /** Sends `message`; false when the server refused it before any answer (the draft comes back). */
  const send = useCallback(
    async (conversationId: string, message: string, afterId: string | null = null): Promise<boolean> => {
      // One answer at a time per person: a second stream would take over the first one's overlay
      // and its Stop handle.
      if (controller.current) return false
      const sentAs = scope
      const mine = new AbortController()
      controller.current = mine
      setError(null)
      stopping.current.delete(conversationId)
      setLive({
        conversationId,
        userText: message,
        afterId,
        position: null,
        steps: [],
        confirms: [],
        text: '',
      })
      let started = false
      let refused = false
      try {
        for await (const event of sendMessage({
          conversationId,
          message,
          headers: sentAs.headers,
          signal: mine.signal,
        })) {
          started = true
          switch (event.type) {
            case 'waiting':
              setLive((turn) => turn && { ...turn, position: event.position })
              break
            // The words before a lookup or a change are not the answer: the server keeps only the
            // words after the last one (ADR-160), and so does the live text.
            case 'step':
              setLive(
                (turn) => turn && { ...turn, position: null, steps: [...turn.steps, event.step], text: '' },
              )
              break
            case 'confirm':
              setLive(
                (turn) =>
                  turn && {
                    ...turn,
                    position: null,
                    confirms: [...turn.confirms, { id: event.id, confirm: event.confirm }],
                    text: '',
                  },
              )
              break
            case 'delta':
              setLive((turn) => turn && { ...turn, position: null, text: turn.text + event.text })
              break
            case 'error':
              if (event.error.code === 'network' && stopping.current.has(conversationId)) break
              setError(new ApiRequestError(0, event.error.code, event.error.message))
              break
            case 'done':
              break
          }
        }
      } catch (caught) {
        if (!mine.signal.aborted) {
          setError(caught)
          refused = !started
        }
      } finally {
        if (controller.current === mine) controller.current = null
        stopping.current.delete(conversationId)
        // The stored rows replace the overlay once they are read, so nothing shows twice or not at all.
        try {
          await refresh(sentAs, conversationId)
        } finally {
          setLive((turn) => (turn?.conversationId === conversationId ? null : turn))
        }
      }
      return !refused
    },
    [scope, refresh],
  )

  /** Stops the answer of a conversation (live here, or started before a reload); the partial answer stays. */
  const stop = useCallback(
    async (conversationId: string) => {
      stopping.current.add(conversationId)
      try {
        await stopTurn(scope, conversationId)
      } catch {
        // Already finished, or gone: the next read says which.
      }
      controller.current?.abort()
      await refresh(scope, conversationId)
    },
    [scope, refresh],
  )

  /** Closes the stream of a conversation that is being deleted. */
  const drop = useCallback((conversationId: string) => {
    setLive((turn) => {
      if (turn?.conversationId === conversationId) controller.current?.abort()
      return turn?.conversationId === conversationId ? null : turn
    })
  }, [])

  const clearError = useCallback(() => setError(null), [])

  return { live, error, fail: setError, clearError, send, stop, drop }
}
