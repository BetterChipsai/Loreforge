import { afterEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError } from './client'
import { parseSse, sendMessage, type SseFrame } from './assistantStream'

const encoder = new TextEncoder()

function streamOf(chunks: Array<string | Uint8Array>): ReadableStream<Uint8Array> {
  return new ReadableStream({
    start(controller) {
      for (const chunk of chunks)
        controller.enqueue(typeof chunk === 'string' ? encoder.encode(chunk) : chunk)
      controller.close()
    },
  })
}

async function frames(chunks: Array<string | Uint8Array>): Promise<SseFrame[]> {
  const found: SseFrame[] = []
  for await (const frame of parseSse(streamOf(chunks))) found.push(frame)
  return found
}

const WIRE =
  ': ping\n\nevent: waiting\ndata: {"type":"waiting","position":2}\n\nevent: delta\ndata: {"type":"delta","text":"Hi"}\n\n'

describe('parseSse', () => {
  const expected: SseFrame[] = [
    { event: 'waiting', data: '{"type":"waiting","position":2}' },
    { event: 'delta', data: '{"type":"delta","text":"Hi"}' },
  ]

  it('reads whole frames and skips comment lines', async () => {
    expect(await frames([WIRE])).toEqual(expected)
  })

  it('gives the same frames however the stream is split into chunks', async () => {
    const bytes = encoder.encode(WIRE)
    for (let at = 0; at <= bytes.length; at += 1) {
      expect(await frames([bytes.slice(0, at), bytes.slice(at)]), `split at ${at}`).toEqual(expected)
    }
    expect(await frames(Array.from(bytes, (byte) => new Uint8Array([byte])))).toEqual(expected)
  })

  it('splits multi-byte characters across chunks without breaking them', async () => {
    const bytes = encoder.encode('event: delta\ndata: {"text":"Ärger – 龍"}\n\n')
    const chunks = Array.from(bytes, (byte) => new Uint8Array([byte]))
    expect(await frames(chunks)).toEqual([{ event: 'delta', data: '{"text":"Ärger – 龍"}' }])
  })

  it('accepts CRLF and CR line ends, even when split between the two', async () => {
    const crlf = 'event: delta\r\ndata: a\r\n\r\n'
    expect(await frames([crlf])).toEqual([{ event: 'delta', data: 'a' }])
    expect(await frames(['event: delta\r', '\ndata: a\r', '\n\r', '\n'])).toEqual([
      { event: 'delta', data: 'a' },
    ])
    expect(await frames(['event: delta\rdata: a\r\r'])).toEqual([{ event: 'delta', data: 'a' }])
  })

  it('joins several data lines with a newline', async () => {
    expect(await frames(['data: one\ndata: two\n\n'])).toEqual([{ event: 'message', data: 'one\ntwo' }])
  })

  it('drops a partial frame at the end', async () => {
    expect(
      await frames(['event: delta\ndata: {"type":"delta","text":"Hi"}\n\nevent: done\ndata: {"ty']),
    ).toEqual([{ event: 'delta', data: '{"type":"delta","text":"Hi"}' }])
  })
})

function respond(body: string | null, init: ResponseInit & { type?: string } = {}) {
  const headers = new Headers(init.headers)
  if (init.type !== undefined) headers.set('Content-Type', init.type)
  return new Response(body === null ? null : streamOf([body]), { status: 200, ...init, headers })
}

const send = (signal?: AbortSignal) =>
  sendMessage({
    conversationId: 'c1',
    message: 'Hello',
    headers: { 'X-View-As': 'p1' },
    ...(signal ? { signal } : {}),
  })

async function collect(events: AsyncGenerator<unknown>) {
  const found: unknown[] = []
  for await (const event of events) found.push(event)
  return found
}

describe('sendMessage', () => {
  afterEach(() => vi.unstubAllGlobals())

  it('posts the message with the view header and yields the events up to the last one', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValue(
        respond(
          [
            'event: step\ndata: {"type":"step","step":{"tool":"search"}}\n\n',
            'event: confirm\ndata: {"type":"confirm","id":"a1","confirm":{"state":"pending"}}\n\n',
            'event: unknown\ndata: {"type":"unknown"}\n\n',
            'event: delta\ndata: not json\n\n',
            'event: delta\ndata: {"type":"delta","text":"Hi"}\n\n',
            'event: done\ndata: {"type":"done","message":{"id":"m"}}\n\n',
            'event: delta\ndata: {"type":"delta","text":"after"}\n\n',
          ].join(''),
          { type: 'text/event-stream; charset=utf-8' },
        ),
      )
    vi.stubGlobal('fetch', fetchMock)

    const events = await collect(send())

    expect(events).toEqual([
      { type: 'step', step: { tool: 'search' } },
      { type: 'confirm', id: 'a1', confirm: { state: 'pending' } },
      { type: 'delta', text: 'Hi' },
      { type: 'done', message: { id: 'm' } },
    ])
    const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit]
    expect(url).toBe('/api/v1/chat/conversations/c1/messages')
    expect(init.method).toBe('POST')
    expect(init.body).toBe('{"message":"Hello"}')
    expect(init.headers).toMatchObject({ 'X-View-As': 'p1', 'Content-Type': 'application/json' })
  })

  it('throws the server error before any event when the request is refused', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(
        new Response(JSON.stringify({ error: { code: 'chat_turn_in_progress', message: 'Wait.' } }), {
          status: 409,
          headers: { 'Content-Type': 'application/json' },
        }),
      ),
    )
    const error = await collect(send()).catch((caught: unknown) => caught)
    expect(error).toBeInstanceOf(ApiRequestError)
    expect(error).toMatchObject({ status: 409, code: 'chat_turn_in_progress' })
  })

  it('throws when an answer is not a stream', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(respond('hello', { type: 'text/html' })))
    await expect(collect(send())).rejects.toMatchObject({ code: 'unknown' })
  })

  it('reports a network error when the connection fails or the stream breaks off', async () => {
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new TypeError('failed')))
    await expect(collect(send())).rejects.toMatchObject({ code: 'network' })

    vi.stubGlobal(
      'fetch',
      vi
        .fn()
        .mockResolvedValue(
          respond('event: delta\ndata: {"type":"delta","text":"Hi"}\n\n', { type: 'text/event-stream' }),
        ),
    )
    expect(await collect(send())).toEqual([
      { type: 'delta', text: 'Hi' },
      { type: 'error', error: { code: 'network', message: 'The server could not be reached.' } },
    ])
  })

  it('ends with the abort error when the caller aborts', async () => {
    const controller = new AbortController()
    vi.stubGlobal(
      'fetch',
      vi.fn((_url: string, init: RequestInit) => {
        return new Promise((_resolve, reject) => {
          init.signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')))
        })
      }),
    )
    const pending = collect(send(controller.signal))
    controller.abort()
    await expect(pending).rejects.toMatchObject({ name: 'AbortError' })
  })
})
