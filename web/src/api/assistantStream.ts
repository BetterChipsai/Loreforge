import { ApiRequestError, type ErrorEnvelope } from './client'
import type { ChatEvent } from './assistant'

/** One server-sent event as the wire carries it. */
export interface SseFrame {
  event: string
  data: string
}

/**
 * Reads server-sent events from a byte stream (the page's CSP leaves `EventSource` out of it: the
 * answer is a POST). Handles frames split across chunks at any byte, `\n`, `\r\n` and `\r` line
 * ends, multi-line `data`, and comment lines (the server's keep-alive pings). A frame that the
 * stream ends in the middle of is dropped.
 */
export async function* parseSse(readable: ReadableStream<Uint8Array>): AsyncGenerator<SseFrame> {
  const reader = readable.getReader()
  const decoder = new TextDecoder()
  let buffer = ''
  let event = ''
  let data: string[] = []
  let started = false

  function* lines(final: boolean): Generator<string> {
    for (;;) {
      const end = buffer.search(/[\r\n]/)
      if (end < 0) return
      // A "\r" at the very end may be the first half of "\r\n": wait for the next chunk.
      if (buffer[end] === '\r' && end === buffer.length - 1 && !final) return
      const line = buffer.slice(0, end)
      const skip = buffer[end] === '\r' && buffer[end + 1] === '\n' ? 2 : 1
      buffer = buffer.slice(end + skip)
      yield line
    }
  }

  function* handle(line: string): Generator<SseFrame> {
    if (line === '') {
      if (started) yield { event: event || 'message', data: data.join('\n') }
      event = ''
      data = []
      started = false
      return
    }
    if (line.startsWith(':')) return
    const colon = line.indexOf(':')
    const field = colon < 0 ? line : line.slice(0, colon)
    let value = colon < 0 ? '' : line.slice(colon + 1)
    if (value.startsWith(' ')) value = value.slice(1)
    if (field === 'event') {
      event = value
      started = true
    } else if (field === 'data') {
      data.push(value)
      started = true
    }
  }

  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      buffer += decoder.decode(value, { stream: true })
      for (const line of lines(false)) yield* handle(line)
    }
    buffer += decoder.decode()
    for (const line of lines(true)) yield* handle(line)
  } finally {
    reader.releaseLock()
  }
}

const EVENT_TYPES: readonly string[] = ['waiting', 'step', 'confirm', 'delta', 'done', 'error']

function isEnvelope(value: unknown): value is ErrorEnvelope {
  return (
    typeof value === 'object' &&
    value !== null &&
    'error' in value &&
    typeof (value as ErrorEnvelope).error?.code === 'string'
  )
}

function toEvent(frame: SseFrame): ChatEvent | null {
  if (!EVENT_TYPES.includes(frame.event)) return null
  try {
    const parsed: unknown = JSON.parse(frame.data)
    if (
      typeof parsed === 'object' &&
      parsed !== null &&
      (parsed as { type?: unknown }).type === frame.event
    ) {
      return parsed as ChatEvent
    }
  } catch {
    // A frame that isn't JSON is skipped.
  }
  return null
}

/** What `error` events carry when the connection failed rather than the server said so. */
function lost(): ChatEvent {
  return { type: 'error', error: { code: 'network', message: 'The server could not be reached.' } }
}

/**
 * Sends a message and yields the answer's events as they arrive. A request the server refuses
 * (busy, too long, not found) throws an `ApiRequestError` before any event; a stream that breaks
 * off without its last event yields a final `error` event with the code `network`. Aborting
 * `signal` ends it with the browser's `AbortError`. The request is same-origin, so the cookie and
 * the `Origin` the CSRF check wants come with it.
 */
export async function* sendMessage({
  conversationId,
  message,
  headers,
  signal,
}: {
  conversationId: string
  message: string
  headers: Record<string, string>
  signal?: AbortSignal
}): AsyncGenerator<ChatEvent> {
  let response: Response
  try {
    response = await fetch(`/api/v1/chat/conversations/${encodeURIComponent(conversationId)}/messages`, {
      method: 'POST',
      headers: { ...headers, 'Content-Type': 'application/json', Accept: 'text/event-stream' },
      body: JSON.stringify({ message }),
      ...(signal ? { signal } : {}),
    })
  } catch (error) {
    if (signal?.aborted) throw error
    throw new ApiRequestError(0, 'network', 'The server could not be reached.')
  }
  if (!response.ok) {
    let body: unknown
    try {
      body = await response.json()
    } catch {
      body = undefined
    }
    if (isEnvelope(body)) {
      throw new ApiRequestError(response.status, body.error.code, body.error.message, body.error.field)
    }
    throw new ApiRequestError(response.status, 'unknown', response.statusText)
  }
  if (!response.body || !(response.headers.get('Content-Type') ?? '').includes('text/event-stream')) {
    throw new ApiRequestError(response.status, 'unknown', 'The answer was not a stream.')
  }

  let ended = false
  try {
    for await (const frame of parseSse(response.body)) {
      const event = toEvent(frame)
      if (!event) continue
      yield event
      if (event.type === 'done' || event.type === 'error') {
        ended = true
        return
      }
    }
  } catch (error) {
    if (signal?.aborted) throw error
  }
  if (!ended) yield lost()
}
