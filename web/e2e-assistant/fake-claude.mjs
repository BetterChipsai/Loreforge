// A fake of the Claude API for the Assistant's end-to-end tests (ADR-155): plain Node, no
// dependencies. The server reaches it through LOREFORGE_DEV_CLOUD_URL (a `dev-tools` build only).
//   POST /v1/messages     answers as server-sent events, deterministically, like fake-ollama.mjs:
//                         no tool result yet   -> a `search` call with the first word of the question longer than 3 letters
//                         after a `search`     -> a `get_page` call with the first `page:<uuid>` of that result
//                                                 (none: "I found nothing.")
//                         after a `get_page`   -> streams "Here is what the cloud says about <title>."
//   GET  /v1/models/{id}  200 (the key test), no tokens
// Both answer 401 while rejecting (PUT /__reject {"on": true}), with an upstream message that holds a
// sentinel, so a spec can prove the app never shows what Anthropic wrote.
//   GET /__requests       everything received: path, the headers that matter and the body
//   DELETE /__requests    forgets them
// Environment: FAKE_CLAUDE_PORT (default 18482).
import { createServer } from 'node:http'

const port = Number(process.env.FAKE_CLAUDE_PORT ?? 18482)
const requests = []
let rejecting = false

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

function frame(response, kind, data) {
  response.write(`event: ${kind}\ndata: ${JSON.stringify({ type: kind, ...data })}\n\n`)
}

function start(response) {
  response.writeHead(200, { 'Content-Type': 'text/event-stream' })
  frame(response, 'message_start', {
    message: {
      id: 'msg_fake',
      role: 'assistant',
      content: [],
      usage: {
        input_tokens: 100,
        cache_read_input_tokens: 0,
        cache_creation_input_tokens: 0,
        output_tokens: 1,
      },
    },
  })
}

function finish(response, stopReason) {
  frame(response, 'message_delta', { delta: { stop_reason: stopReason }, usage: { output_tokens: 10 } })
  frame(response, 'message_stop', {})
  response.end()
}

let toolCounter = 0
function toolUse(response, name, input) {
  start(response)
  const id = `toolu_fake_${++toolCounter}`
  frame(response, 'content_block_start', {
    index: 0,
    content_block: { type: 'tool_use', id, name, input: {} },
  })
  const text = JSON.stringify(input)
  const half = Math.floor(text.length / 2)
  for (const part of [text.slice(0, half), text.slice(half)]) {
    frame(response, 'content_block_delta', {
      index: 0,
      delta: { type: 'input_json_delta', partial_json: part },
    })
  }
  frame(response, 'content_block_stop', { index: 0 })
  finish(response, 'tool_use')
}

async function say(response, text) {
  start(response)
  frame(response, 'content_block_start', { index: 0, content_block: { type: 'text', text: '' } })
  const words = text.split(/(?<= )/)
  const size = Math.max(1, Math.ceil(words.length / 5))
  for (let at = 0; at < words.length; at += size) {
    frame(response, 'content_block_delta', {
      index: 0,
      delta: { type: 'text_delta', text: words.slice(at, at + size).join('') },
    })
    await sleep(40)
  }
  frame(response, 'content_block_stop', { index: 0 })
  finish(response, 'end_turn')
}

const blocks = (message) =>
  typeof message.content === 'string' ? [{ type: 'text', text: message.content }] : (message.content ?? [])
const resultText = (block) =>
  typeof block.content === 'string'
    ? block.content
    : (block.content ?? []).map((part) => part.text ?? '').join('')

/** The question (the last user message that holds text) and what came after it. */
function lastTurn(messages) {
  let at = -1
  messages.forEach((message, index) => {
    if (message.role === 'user' && blocks(message).some((block) => block.type === 'text')) at = index
  })
  const question =
    at < 0
      ? ''
      : blocks(messages[at])
          .filter((block) => block.type === 'text')
          .map((block) => block.text)
          .join('\n')
  return { question, after: messages.slice(at + 1) }
}

async function answer(response, body) {
  const { question, after } = lastTurn(body.messages ?? [])
  const names = new Map()
  const results = []
  for (const message of after) {
    for (const block of blocks(message)) {
      if (block.type === 'tool_use') names.set(block.id, block.name)
      if (block.type === 'tool_result')
        results.push({ name: names.get(block.tool_use_id), text: resultText(block) })
    }
  }
  const last = results.at(-1)
  if (!last) {
    const word = question.match(/[\p{L}\p{N}']+/gu)?.find((candidate) => candidate.length > 3) ?? question
    return toolUse(response, 'search', { query: word })
  }
  if (last.name === 'search') {
    const id = /page:([0-9a-f-]{36})/.exec(last.text)?.[1]
    return id ? toolUse(response, 'get_page', { pageId: id }) : say(response, 'I found nothing.')
  }
  const title = /^#\s+(.+)$/m.exec(last.text)?.[1]?.trim() ?? 'that page'
  return say(response, `Here is what the cloud says about ${title}.`)
}

function rejected(response) {
  response.writeHead(401, { 'Content-Type': 'application/json' }).end(
    JSON.stringify({
      type: 'error',
      error: { type: 'authentication_error', message: 'UPSTREAM-SENTINEL invalid x-api-key' },
    }),
  )
}

createServer((request, response) => {
  const url = new URL(request.url ?? '/', 'http://localhost')
  const record = (body) =>
    requests.push({
      method: request.method,
      path: url.pathname,
      headers: {
        'x-api-key': request.headers['x-api-key'],
        'anthropic-version': request.headers['anthropic-version'],
        'anthropic-beta': request.headers['anthropic-beta'],
      },
      body,
    })
  if (request.method === 'GET' && url.pathname === '/') {
    response.writeHead(200, { 'Content-Type': 'text/plain' }).end('fake claude')
  } else if (request.method === 'GET' && url.pathname === '/__requests') {
    response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(requests))
  } else if (request.method === 'DELETE' && url.pathname === '/__requests') {
    requests.length = 0
    response.writeHead(204).end()
  } else if (request.method === 'PUT' && url.pathname === '/__reject') {
    let text = ''
    request.on('data', (part) => (text += part))
    request.on('end', () => {
      rejecting = JSON.parse(text || '{}').on === true
      response.writeHead(204).end()
    })
  } else if (request.method === 'GET' && url.pathname.startsWith('/v1/models/')) {
    record(null)
    if (rejecting) return rejected(response)
    response.writeHead(200, { 'Content-Type': 'application/json' }).end(
      JSON.stringify({
        id: url.pathname.split('/').pop(),
        max_input_tokens: 1_000_000,
        max_tokens: 128_000,
      }),
    )
  } else if (request.method === 'POST' && url.pathname === '/v1/messages') {
    let text = ''
    request.on('data', (part) => (text += part))
    request.on('end', () => {
      let body
      try {
        body = JSON.parse(text)
      } catch {
        response.writeHead(400).end('bad json')
        return
      }
      record(body)
      if (rejecting) return rejected(response)
      answer(response, body).catch(() => response.destroy())
    })
  } else {
    response.writeHead(404).end('not found')
  }
}).listen(port, '127.0.0.1', () => console.log(`fake claude on ${port}`))
