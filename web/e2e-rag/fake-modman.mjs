// A fake of the module manager (crates/modman, ADR-152) for the end-to-end tests
// (playwright.rag.config.ts): a dependency-free Node HTTP server with the manager's API for
// `sourcebooks` and `assistant` (ADR-155, which share the model server) and for `test-module`, a
// module on trial (ADR-163), behind its bearer token, which it writes to a file at start as the real
// manager does. Sourcebooks adopts the hand-made setup the suite runs (installed), the others start
// uninstalled, and every job moves through its steps in a few seconds (see durations) and succeeds.
// Once `test-module` 1.0.0 is installed, 1.1.0 is there to update to.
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

/** The module that comes the way a release's modules do: with versions, and an update. */
const LISTED = 'test-module'
const FIRST = '1.0.0'
const NEWER = '1.1.0'

const STEP_MS = 500
/**
 * How long each step of a job takes. The page asks every 2 s while a job runs, so what a spec must
 * see lasts longer than that: the Assistant's language model download (its percent), every step
 * of its uninstall (the shared note on the first step), and the test module's first long step.
 */
function durations(key, action) {
  return STEPS[key][action].map((name) => {
    if (key === LISTED) return name === 'pull' || name === 'stop' ? 2500 : STEP_MS
    if (key !== 'assistant') return STEP_MS
    if (action === 'uninstall') return 1500
    return name === 'language_model' ? 2500 : STEP_MS
  })
}
const STEPS = {
  sourcebooks: {
    install: ['check', 'build', 'pull', 'create', 'models', 'language_model', 'start'],
    uninstall: ['stop', 'library', 'models', 'images'],
  },
  // The Assistant (ADR-155) shares the model server with Sourcebooks: it builds nothing (the
  // step is skipped), fetches no model files and downloads only its language model. Every install
  // has the manager's seven steps.
  assistant: {
    install: ['check', 'build', 'pull', 'create', 'models', 'language_model', 'start'],
    uninstall: ['stop', 'library', 'models', 'images'],
  },
  [LISTED]: {
    install: ['check', 'pull', 'create', 'models', 'start'],
    update: ['check', 'pull', 'create', 'models', 'start'],
    uninstall: ['stop', 'library', 'models', 'images'],
  },
}
/** What Loreforge's install sends: the service's token. */
const SERVICE_TOKEN = /^[A-Za-z0-9._~-]{32,256}$/

/** Each module, as the manager would show it: Sourcebooks adopts the hand-made setup the suite runs. */
const modules = {
  sourcebooks: { installed: true, library: true, models: true, job: null, nextId: 1 },
  assistant: { installed: false, library: false, models: false, job: null, nextId: 1 },
  [LISTED]: { installed: false, library: false, models: false, job: null, nextId: 1, version: FIRST },
}

/** The notes the real manager puts on a step (modules/manager, ADR-155). */
function noteFor(key, job, name) {
  if (key !== 'assistant') return undefined
  if (job.action === 'install') {
    if (name === 'build' || name === 'models') return { state: 'skipped', note: 'not_needed' }
  } else if (modules.sourcebooks.installed) {
    // The model server stays for Sourcebooks: the stop step, and the models step if asked to delete them.
    if (name === 'stop' || (name === 'models' && job.deleteModels)) return { note: 'shared' }
  }
  return undefined
}

/** The job as it stands now; a job past its last step has succeeded. */
function currentJob(key) {
  const module = modules[key]
  const job = module.job
  if (!job) return null
  const names = STEPS[key][job.action]
  // The steps whose time is over.
  const elapsed = Date.now() - job.startedAt
  let done = 0
  let total = 0
  for (const ms of durations(key, job.action)) {
    total += ms
    if (total <= elapsed) done += 1
  }
  if (job.state === 'running' && done >= names.length) {
    job.state = 'succeeded'
    job.finishedAt = job.startedAt + total
    module.installed = job.action !== 'uninstall'
    if (job.action === 'install') module.models = true
    if (key === LISTED) {
      if (job.action === 'install') module.library = true
      // What an install would bring next: the first version again after an uninstall.
      module.version = job.action === 'update' ? NEWER : FIRST
    }
    if (job.deleteLibrary) module.library = false
    if (job.deleteModels) module.models = false
  }
  return {
    id: job.id,
    module: key,
    action: job.action,
    state: job.state,
    steps: names.map((name, index) => {
      const extra = noteFor(key, job, name)
      if (job.state !== 'running' || index < done) return { name, state: 'done', ...extra }
      if (index > done) return { name, state: 'pending' }
      // The Assistant's skipped steps are never running; its language model is the download that
      // shows progress. Sourcebooks' build shows progress, as the real manager's does.
      if (key === 'assistant') {
        if (extra?.state === 'skipped') return { name, ...extra }
        return name === 'language_model'
          ? { name, state: 'running', percent: 50 }
          : { name, state: 'running' }
      }
      return name === 'build' || name === 'pull'
        ? { name, state: 'running', percent: 50 }
        : { name, state: 'running' }
    }),
    startedAt: job.startedAt,
    ...(job.finishedAt ? { finishedAt: job.finishedAt } : {}),
  }
}

/** The shared model server, with the installed modules that need it. */
function components(key) {
  const other = key === 'assistant' ? 'sourcebooks' : 'assistant'
  return [
    {
      key: 'ollama',
      present: true,
      running: true,
      image: 'ollama/ollama:0.40.22',
      outdated: false,
      gpu: false,
      onGateway: true,
      usedBy: modules[other].installed ? [other] : [],
    },
  ]
}

/** What the manager says of a listed module besides what every module has. */
function versions(module) {
  const listed = module.installed ? NEWER : FIRST
  return {
    ...(module.installed ? { installedVersion: module.version } : {}),
    listedVersion: listed,
    updateAvailable: module.installed && module.version !== listed,
    trial: true,
    connected: module.installed,
  }
}

function status(key) {
  const module = modules[key]
  const current = currentJob(key)
  const running = current?.state === 'running'
  let state = module.installed ? 'installed' : 'not_installed'
  if (running)
    state = { install: 'installing', update: 'updating', uninstall: 'uninstalling' }[current.action]
  return {
    key,
    state,
    containers: [],
    library: { present: module.library, hostFolder: false },
    models: { present: module.models, hostFolder: false },
    components: key === LISTED ? [] : components(key),
    ...(current ? { job: current } : {}),
    ...(key === LISTED ? { listed: versions(module) } : {}),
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

function start(key, action, choices) {
  if (Object.keys(modules).some((other) => currentJob(other)?.state === 'running')) return null
  const module = modules[key]
  module.job = { id: module.nextId++, action, state: 'running', startedAt: Date.now(), ...choices }
  return currentJob(key)
}

async function handle(request, response) {
  const path = new URL(request.url ?? '/', 'http://fake').pathname
  if (request.method === 'GET' && path === '/v1/health') return send(response, 200, { ok: true })
  if (!authorized(request)) return error(response, 401, 'unauthorized')
  // It never got a release's module list: a trial needs none.
  if (request.method === 'GET' && path === '/v1/release') return send(response, 200, { release: null })
  const match = /^\/v1\/modules\/([a-z][a-z0-9-]*)(?:\/([a-z]+))?$/.exec(path)
  const key = match?.[1]
  if (!key || !(key in modules)) return error(response, 404, 'unknown_module')
  const module = modules[key]
  const action = match[2]
  if (request.method === 'GET' && !action) return send(response, 200, status(key))
  if (request.method === 'GET' && action === 'preflight') {
    return send(response, 200, {
      key,
      dockerVersion: '27.3.1',
      gpu: false,
      freeBytes: 120 * 1024 ** 3,
      neededBytes: { sourcebooks: 50, assistant: 28, [LISTED]: 3 }[key] * 1024 ** 3,
      enoughSpace: true,
      existing: { containers: module.installed, image: true, library: module.library, models: module.models },
      components: key === LISTED ? [] : components(key),
    })
  }
  if (request.method === 'POST' && (action === 'install' || (action === 'update' && key === LISTED))) {
    const body = await readJson(request)
    // A service needs its token; the Assistant has none.
    if (key !== 'assistant' && (typeof body.token !== 'string' || !SERVICE_TOKEN.test(body.token))) {
      return error(response, 400, 'invalid_token')
    }
    if (action === 'update' && !versions(module).updateAvailable) return error(response, 409, 'up_to_date')
    const started = start(key, action, {})
    return started ? send(response, 202, started) : error(response, 409, 'busy')
  }
  if (request.method === 'POST' && action === 'uninstall') {
    const body = await readJson(request)
    const started = start(key, 'uninstall', {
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
