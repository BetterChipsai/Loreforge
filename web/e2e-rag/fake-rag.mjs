// A fake of the Sourcebooks RAG service for the end-to-end tests (playwright.rag.config.ts): a
// dependency-free Node HTTP server that answers the service contract
// (modules/dnd-rag/contract/README.md) with the contract's own example answers, behind the same
// bearer token check. Uploads are read to the end and become jobs that finish after a moment.
//
//   FAKE_RAG_PORT   the port on 127.0.0.1 (default 18281)
//   FAKE_RAG_TOKEN  the bearer token Loreforge must send (RAG_TOKEN there), at least 32 characters
//   FAKE_RAG_UPLOAD_DELAY_MS  a pause after each chunk of an upload (default 10), so a browser test
//                             can see its progress

import { timingSafeEqual } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { createServer } from 'node:http'

const port = Number(process.env.FAKE_RAG_PORT ?? 18281)
const token = process.env.FAKE_RAG_TOKEN ?? ''
const uploadDelay = Number(process.env.FAKE_RAG_UPLOAD_DELAY_MS ?? 10)
if (token.length < 32) throw new Error('Set FAKE_RAG_TOKEN to at least 32 characters.')

const contract = new URL('../../modules/dnd-rag/contract/', import.meta.url)
const file = (name) => readFileSync(new URL(name, contract))
const fixture = (name) => JSON.parse(file(name).toString('utf8'))

const PAGE_PNG = file('page.png')
const LIBRARY_ZIP = file('foundry-library.zip')
const FOUNDRY_ENTITY = file('foundry.entity.json')
const ENTITY = fixture('entity.json')
const MAX_UPLOAD_MB = fixture('status.json').max_upload_mb

/** The entities the fixtures name, so an entity opened from a suggestion is the one shown. */
const ENTITIES = {
  [ENTITY.entity.id]: {},
  'example-bestiary-a34e3167-creature-ash-drake-p13': { name: 'Ash Drake', cr: 5, pages: [13] },
  'example-bestiary-a34e3167-creature-cinder-wisp-p14': {
    name: 'Cinder Wisp',
    cr: 0.5,
    pages: [14],
    provenance: 'ocr_derived',
    needs_review: true,
    exportable: false,
  },
}

const ID = /^[a-z0-9][a-z0-9-]{0,199}$/
const JOB_ID = /^[0-9a-f]{12,32}$/

/** An answer whose text tries to be markup: it must reach the page as text. */
const INJECTED = '<img src=x onerror=alert(1)>'

// ---- state ------------------------------------------------------------------------------------

/** Uploaded books, newest first: `{ id, name, createdAt }`. */
const uploads = []
const answering = new Set()

/** A job's state follows from its age: waiting, then reading, then done. */
function jobView(upload) {
  const age = Date.now() - upload.createdAt
  const status = age < 1000 ? 'queued' : age < 2500 ? 'running' : 'done'
  return {
    id: upload.id,
    status,
    files: [upload.name],
    entities: status === 'done' ? 42 : null,
    error: null,
    created_at: upload.createdAt,
    finished_at: status === 'done' ? upload.createdAt + 2500 : null,
  }
}

function allJobs() {
  return [...uploads.map(jobView), ...fixture('jobs.json').jobs]
}

// ---- answers ----------------------------------------------------------------------------------

function send(response, status, body, type = 'application/json') {
  const bytes =
    body === undefined ? Buffer.alloc(0) : Buffer.isBuffer(body) ? body : Buffer.from(JSON.stringify(body))
  response.writeHead(status, { 'Content-Type': type, 'Content-Length': bytes.length })
  response.end(bytes)
}

const error = (response, status, code, message = code) => send(response, status, { error: code, message })

function authorized(request) {
  const expected = Buffer.from(`Bearer ${token}`)
  const given = Buffer.from(request.headers.authorization ?? '')
  return given.length === expected.length && timingSafeEqual(given, expected)
}

async function readJson(request) {
  const chunks = []
  for await (const chunk of request) chunks.push(chunk)
  try {
    return JSON.parse(Buffer.concat(chunks).toString('utf8'))
  } catch {
    return {}
  }
}

function lookup(q) {
  const query = q.toLowerCase()
  if (query === 'ash') return fixture('lookup.disambiguation.json')
  if (query.includes('grskvel')) return fixture('lookup.not_found.json')
  if (query.includes('swim')) return fixture('lookup.field.json')
  return fixture('lookup.statblock.json')
}

function entity(id) {
  const known = ENTITIES[id]
  if (!known) return null
  const view = structuredClone(ENTITY)
  Object.assign(view.entity, { id }, known)
  if (known.name) view.text = view.text.replace('Ash Wyrmling', known.name)
  return view
}

/** A model name as Ollama spells it, as the service checks it. */
const MODEL_NAME = /^[A-Za-z0-9][A-Za-z0-9._:/+-]{0,199}$/

/** The chat answer, by the message's words. */
function turn(message) {
  const text = message.toLowerCase()
  if (text.includes('inject')) {
    const answer = fixture('chat.answer.json')
    answer.text = `Careful: ${INJECTED} is not a spell [Example Bestiary.pdf p.12]. See also [${INJECTED}.pdf p.3].`
    return answer
  }
  if (text.includes('flumph')) {
    return {
      mode: 'answer',
      kind: 'not_found',
      text: 'Your library says nothing about flumphs.',
      sources: [],
    }
  }
  if (text.includes('which')) return fixture('chat.roll_clarify.json')
  if (text.includes('roll')) return fixture('chat.roll.json')
  if (text.includes('suggest')) return fixture('chat.suggestion.json')
  return fixture('chat.answer.json')
}

async function chat(request, response) {
  const body = await readJson(request)
  const session = String(body.session_id ?? '')
  const message = String(body.message ?? '')
  // Loreforge names the model with every question (ADR-161): the service has none of its own.
  const model = body.llm?.model
  if (
    !/^[0-9a-f]{12,64}$/.test(session) ||
    message.length < 1 ||
    message.length > 2000 ||
    typeof model !== 'string' ||
    !MODEL_NAME.test(model)
  ) {
    return error(response, 400, 'invalid')
  }
  if (answering.has(session)) return error(response, 429, 'busy')
  answering.add(session)
  try {
    // A moment of thinking, as the real service takes (much longer, with the model).
    await new Promise((resolve) => setTimeout(resolve, message.toLowerCase().includes('slow') ? 4000 : 300))
    send(response, 200, turn(message))
  } finally {
    answering.delete(session)
  }
}

/** Whether a book would be taken: `null` if so, otherwise the error to answer. */
function refusal(name, size) {
  if (typeof name !== 'string' || !/^[^/\\<>:"|?*\0]{1,176}\.pdf$/i.test(name)) return [400, 'invalid']
  if (name === 'Exists.pdf' || uploads.some((upload) => upload.name === name)) return [409, 'exists']
  if (!Number.isInteger(size) || size < 5) return [400, 'invalid']
  if (size > MAX_UPLOAD_MB * 1024 * 1024) return [413, 'too_large']
  return null
}

async function upload(request, response, name) {
  const length = Number(request.headers['content-length'])
  const type = (request.headers['content-type'] ?? '').split(';')[0].trim().toLowerCase()
  const refused = type === 'application/pdf' ? refusal(name, length) : [400, 'invalid']
  if (refused) {
    request.resume()
    return error(response, ...refused)
  }
  let received = 0
  let head = Buffer.alloc(0)
  for await (const chunk of request) {
    if (head.length < 5) head = Buffer.concat([head, chunk]).subarray(0, 5)
    received += chunk.length
    if (uploadDelay > 0) await new Promise((resolve) => setTimeout(resolve, uploadDelay))
  }
  if (received !== length || head.toString('latin1') !== '%PDF-') return error(response, 400, 'invalid')
  const id = Array.from({ length: 12 }, () => Math.floor(Math.random() * 16).toString(16)).join('')
  const entry = { id, name, createdAt: Date.now() }
  uploads.unshift(entry)
  send(response, 202, jobView(entry))
}

async function handle(request, response) {
  const url = new URL(request.url ?? '/', `http://127.0.0.1:${port}`)
  const segments = url.pathname.split('/').filter(Boolean).map(decodeURIComponent)
  const route = `${request.method} /${segments.join('/')}`

  if (route === 'GET /health') return send(response, 200, { status: 'ok' })
  if (!authorized(request)) return error(response, 401, 'unauthorized', 'Missing or wrong bearer token.')

  const [api, area, id, part, page] = segments
  if (api !== 'api') return error(response, 404, 'not_found')

  if (request.method === 'GET' && area === 'status' && !id) {
    const status = fixture('status.json')
    const model = url.searchParams.get('model')
    if (model !== null && !MODEL_NAME.test(model)) return error(response, 400, 'invalid')
    // Every model counts as downloaded here; without `?model=` the service can't say.
    status.llm.model_ready = model === null ? null : true
    const running = uploads.map(jobView).find((job) => job.status === 'running')
    status.ingest = {
      running: running?.id ?? null,
      queued: uploads.map(jobView).filter((job) => job.status === 'queued').length,
    }
    return send(response, 200, status)
  }
  if (request.method === 'GET' && area === 'ask' && !id) {
    const q = url.searchParams.get('q') ?? ''
    if (q.length < 1 || q.length > 200) return error(response, 400, 'invalid')
    return send(response, 200, lookup(q))
  }
  if (request.method === 'GET' && area === 'entities' && id && ID.test(id)) {
    const known = entity(id)
    if (!part) return known ? send(response, 200, known) : error(response, 404, 'not_found')
    if (part === 'source' && !page) {
      const wanted = url.searchParams.get('page')
      if (known && wanted !== null && !known.entity.pages.includes(Number(wanted))) {
        return error(response, 404, 'not_found')
      }
      return send(response, 200, PAGE_PNG, 'image/png')
    }
    if (part === 'foundry' && !page) {
      if (!known) return error(response, 404, 'not_found')
      if (!known.entity.exportable) return error(response, 404, 'not_exportable')
      return send(response, 200, FOUNDRY_ENTITY)
    }
  }
  if (request.method === 'GET' && area === 'books' && id && part === 'pages' && page) {
    const number = Number(page)
    if (!ID.test(id) || !Number.isInteger(number) || number < 1 || number > 400) {
      return error(response, 404, 'not_found')
    }
    return send(response, 200, PAGE_PNG, 'image/png')
  }
  if (request.method === 'GET' && area === 'foundry' && id === 'library.zip' && !part) {
    return send(response, 200, LIBRARY_ZIP, 'application/zip')
  }
  if (request.method === 'POST' && area === 'chat' && !id) return chat(request, response)
  if (request.method === 'DELETE' && area === 'chat' && id === 'sessions' && part && !page) {
    return send(response, 204)
  }
  if (request.method === 'POST' && area === 'books' && id === 'preflight' && !part) {
    const body = await readJson(request)
    const refused = refusal(body.name, body.size)
    return refused ? error(response, ...refused) : send(response, 204)
  }
  if (request.method === 'PUT' && area === 'books' && id && !part) return upload(request, response, id)
  if (request.method === 'GET' && area === 'jobs' && !id) return send(response, 200, { jobs: allJobs() })
  if (request.method === 'GET' && area === 'jobs' && id && !part) {
    const job = JOB_ID.test(id) ? allJobs().find((candidate) => candidate.id === id) : undefined
    return job ? send(response, 200, job) : error(response, 404, 'not_found')
  }
  return error(response, 404, 'not_found')
}

createServer((request, response) => {
  handle(request, response).catch((failure) => {
    console.error('fake-rag:', failure)
    if (!response.headersSent) error(response, 500, 'internal')
    else response.destroy()
  })
}).listen(port, '127.0.0.1', () => {
  console.log(`fake RAG service on http://127.0.0.1:${port}`)
})
