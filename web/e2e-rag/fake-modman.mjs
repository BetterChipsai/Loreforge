// A fake of the module manager (crates/modman, ADR-152) for the end-to-end tests
// (playwright.rag.config.ts): a dependency-free Node HTTP server with the manager's API for one
// module, `sourcebooks`, behind its bearer token, which it writes to a file at start as the real
// manager does. It adopts the hand-made setup the suite runs (installed), and every install or
// uninstall moves one step every STEP_MS and succeeds.
//
//   FAKE_MODMAN_PORT        the port on 127.0.0.1 (default 18282)
//   FAKE_MODMAN_TOKEN_FILE  where it writes its token (Loreforge's MODMAN_TOKEN_FILE)

import { randomBytes, timingSafeEqual } from 'node:crypto'
import { mkdirSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { dirname } from 'node:path'

const port = Number(process.env.FAKE_MODMAN_PORT ?? 18282)
const tokenFile = process.env.FAKE_MODMAN_TOKEN_FILE ?? ''
if (!tokenFile) throw new Error('Set FAKE_MODMAN_TOKEN_FILE.')
const token = randomBytes(32).toString('hex')
mkdirSync(dirname(tokenFile), { recursive: true })
writeFileSync(tokenFile, `${token}\n`, { mode: 0o640 })

const STEP_MS = 500
const STEPS = {
  install: ['check', 'build', 'pull', 'create', 'models', 'language_model', 'start'],
  uninstall: ['stop', 'library', 'models', 'images'],
}
/** What Loreforge's install sends: the service's token. */
const SERVICE_TOKEN = /^[A-Za-z0-9._~-]{32,256}$/

let installed = true
let library = true
let models = true
/** The running job, or the last one. */
let job = null
let nextId = 1

/** The job as it stands now; a job past its last step has succeeded. */
function currentJob() {
  if (!job) return null
  const names = STEPS[job.action]
  const done = Math.floor((Date.now() - job.startedAt) / STEP_MS)
  if (job.state === 'running' && done >= names.length) {
    job.state = 'succeeded'
    job.finishedAt = job.startedAt + names.length * STEP_MS
    installed = job.action === 'install'
    if (job.action === 'install') models = true
    if (job.deleteLibrary) library = false
    if (job.deleteModels) models = false
  }
  return {
    id: job.id,
    module: 'sourcebooks',
    action: job.action,
    state: job.state,
    steps: names.map((name, index) => {
      if (job.state !== 'running' || index < done) return { name, state: 'done' }
      if (index > done) return { name, state: 'pending' }
      return name === 'build' ? { name, state: 'running', percent: 50 } : { name, state: 'running' }
    }),
    startedAt: job.startedAt,
    ...(job.finishedAt ? { finishedAt: job.finishedAt } : {}),
  }
}

function status() {
  const current = currentJob()
  const running = current?.state === 'running'
  let state = installed ? 'installed' : 'not_installed'
  if (running) state = current.action === 'install' ? 'installing' : 'uninstalling'
  return {
    key: 'sourcebooks',
    state,
    containers: [],
    library: { present: library, hostFolder: false },
    models: { present: models, hostFolder: false },
    ...(current ? { job: current } : {}),
  }
}

function send(response, statusCode, body) {
  const bytes = Buffer.from(JSON.stringify(body))
  response.writeHead(statusCode, { 'content-type': 'application/json', 'content-length': bytes.length })
  response.end(bytes)
}

const error = (response, statusCode, code) => send(response, statusCode, { error: { code, message: code } })

function authorized(request) {
  const expected = Buffer.from(`Bearer ${token}`)
  const given = Buffer.from(request.headers.authorization ?? '')
  return given.length === expected.length && timingSafeEqual(given, expected)
}

async function readJson(request) {
  const chunks = []
  for await (const chunk of request) chunks.push(chunk)
  const text = Buffer.concat(chunks).toString('utf8').trim()
  return text ? JSON.parse(text) : {}
}

function start(action, choices) {
  if (currentJob()?.state === 'running') return null
  job = { id: nextId++, action, state: 'running', startedAt: Date.now(), ...choices }
  return currentJob()
}

async function handle(request, response) {
  const path = new URL(request.url ?? '/', 'http://fake').pathname
  if (request.method === 'GET' && path === '/v1/health') return send(response, 200, { ok: true })
  if (!authorized(request)) return error(response, 401, 'unauthorized')
  const base = '/v1/modules/sourcebooks'
  if (request.method === 'GET' && path === base) return send(response, 200, status())
  if (request.method === 'GET' && path === `${base}/preflight`) {
    return send(response, 200, {
      key: 'sourcebooks',
      dockerVersion: '27.3.1',
      gpu: false,
      freeBytes: 120 * 1024 ** 3,
      neededBytes: 40 * 1024 ** 3,
      enoughSpace: true,
      existing: { containers: installed, image: true, library, models },
    })
  }
  if (request.method === 'POST' && path === `${base}/install`) {
    const body = await readJson(request)
    if (typeof body.token !== 'string' || !SERVICE_TOKEN.test(body.token)) {
      return error(response, 400, 'invalid_token')
    }
    const started = start('install', {})
    return started ? send(response, 202, started) : error(response, 409, 'busy')
  }
  if (request.method === 'POST' && path === `${base}/uninstall`) {
    const body = await readJson(request)
    const started = start('uninstall', {
      deleteLibrary: body.deleteLibrary === true,
      deleteModels: body.deleteModels === true,
    })
    return started ? send(response, 202, started) : error(response, 409, 'busy')
  }
  return error(response, 404, 'not_found')
}

createServer((request, response) => {
  handle(request, response).catch((failure) => {
    console.error('fake-modman:', failure)
    if (!response.headersSent) error(response, 500, 'internal')
    else response.destroy()
  })
}).listen(port, '127.0.0.1', () => {
  console.log(`fake module manager on http://127.0.0.1:${port}`)
})
