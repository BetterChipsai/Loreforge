// A fake of the speech-to-text service (modules/speech-to-text/contract, ADR-164) for the end-to-end
// tests: plain Node, no dependencies. The server reaches it through LOREFORGE_DEV_SPEECH_URL (a
// `dev-tools` build only). It keeps recordings in memory and "hears" what the test wrote into the
// file: a JSON array of lines ([{start_ms, end_ms, text}]) after the marker `SPOKEN:`. A recording is
// queued, then running for one answer, then done. One that holds `NO-GPU-MEMORY` fails twice: Loreforge itself
// tries a second time.
// Environment: FAKE_SPEECH_PORT (default 18483), FAKE_SPEECH_DURATION_MS (default 8000).
import { createServer } from 'node:http'

const port = Number(process.env.FAKE_SPEECH_PORT ?? 18483)
const duration = Number(process.env.FAKE_SPEECH_DURATION_MS ?? 8000)
const TOKEN = 'development-speech-to-text-token'
const MARKER = Buffer.from('SPOKEN:')
/** id -> { bytes, receivedAt, transcript, attempts } */
const recordings = new Map()

const BASE = { 'X-Speech-Contract': '1' }

function json(response, status, value) {
  response.writeHead(status, { ...BASE, 'Content-Type': 'application/json' })
  response.end(JSON.stringify(value))
}

const fail = (response, status, error) => json(response, status, { error, message: error })

function empty(response) {
  response.writeHead(204, BASE)
  response.end()
}

async function read(request) {
  const chunks = []
  for await (const chunk of request) chunks.push(chunk)
  return Buffer.concat(chunks)
}

const view = (id, { bytes, receivedAt }) => ({
  id,
  size: bytes.length,
  media_type: 'audio/wav',
  duration_ms: duration,
  received_at: receivedAt,
})

function spoken(bytes) {
  const at = bytes.lastIndexOf(MARKER)
  return at < 0 ? [] : JSON.parse(bytes.subarray(at + MARKER.length).toString('utf8'))
}

/** Each look at a transcript takes it one step further. */
function look(recording) {
  const { transcript } = recording
  const answer = (fields) => ({
    status: transcript.status,
    language: transcript.language,
    position_ms: 0,
    error: null,
    lines: [],
    ...fields,
  })
  if (transcript.status === 'queued') {
    transcript.status = 'running'
    return answer({ status: 'queued' })
  }
  if (transcript.status === 'running') {
    const fails = recording.bytes.includes('NO-GPU-MEMORY') && recording.attempts <= 2
    transcript.status = fails ? 'failed' : 'done'
    return answer({ status: 'running', position_ms: duration / 2 })
  }
  if (transcript.status === 'failed') return answer({ error: 'gpu_memory' })
  return answer({ position_ms: duration, lines: spoken(recording.bytes) })
}

function sound(request, response, { bytes }) {
  const range = /^bytes=(\d+)-(\d*)$/.exec(request.headers.range ?? '')
  const headers = { ...BASE, 'Content-Type': 'audio/wav', 'Accept-Ranges': 'bytes' }
  if (!range) {
    response.writeHead(200, { ...headers, 'Content-Length': bytes.length })
    return response.end(bytes)
  }
  const from = Number(range[1])
  const to = Math.min(range[2] ? Number(range[2]) : Infinity, bytes.length - 1)
  if (from > to) {
    response.writeHead(416, { ...headers, 'Content-Range': `bytes */${bytes.length}` })
    return response.end()
  }
  response.writeHead(206, {
    ...headers,
    'Content-Length': to - from + 1,
    'Content-Range': `bytes ${from}-${to}/${bytes.length}`,
  })
  response.end(bytes.subarray(from, to + 1))
}

const server = createServer(async (request, response) => {
  const { pathname } = new URL(request.url, 'http://fake')
  if (pathname === '/' || pathname === '/health') return json(response, 200, { status: 'ok' })
  if (request.headers.authorization !== `Bearer ${TOKEN}`) return fail(response, 401, 'unauthorized')
  if (pathname === '/api/status') {
    return json(response, 200, {
      ready: true,
      device: 'gpu',
      languages: ['de', 'en'],
      max_upload_bytes: 4 * 1024 ** 3,
      running: null,
      queued: 0,
    })
  }
  if (pathname === '/api/recordings') {
    return json(response, 200, { recordings: [...recordings].map(([id, one]) => view(id, one)) })
  }
  const [, id, part] = /^\/api\/recordings\/([0-9a-f]{32})(?:\/(transcript|audio))?$/.exec(pathname) ?? []
  if (!id) return fail(response, 404, 'not_found')
  const recording = recordings.get(id)
  const route = `${request.method} ${part ?? ''}`.trim()
  if (route === 'PUT') {
    const bytes = await read(request)
    if (recording) return fail(response, 409, 'exists')
    if (bytes.subarray(0, 4).toString('latin1') !== 'RIFF') return fail(response, 400, 'not_audio')
    const added = { bytes, receivedAt: Date.now(), transcript: null, attempts: 0 }
    recordings.set(id, added)
    return json(response, 201, view(id, added))
  }
  if (route === 'DELETE') {
    recordings.delete(id)
    return empty(response)
  }
  if (!recording) return fail(response, 404, 'not_found')
  if (route === 'GET audio') return sound(request, response, recording)
  if (route === 'PUT transcript') {
    const { language } = JSON.parse((await read(request)).toString('utf8'))
    recording.transcript = { status: 'queued', language }
    recording.attempts += 1
    return json(response, 202, {
      status: 'queued',
      language,
      position_ms: 0,
      error: null,
      lines: [],
    })
  }
  if (route === 'DELETE transcript') {
    recording.transcript = null
    return empty(response)
  }
  if (route === 'GET transcript' && recording.transcript) return json(response, 200, look(recording))
  return fail(response, 404, 'not_found')
})
server.listen(port, '127.0.0.1')
