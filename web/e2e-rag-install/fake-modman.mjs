// A fake of the module manager (crates/modman, ADR-152, ADR-163) for the end-to-end tests
// (playwright.rag-install.config.ts): a dependency-free Node HTTP server with the manager's API,
// behind its bearer token, which it writes to a file at start as the real manager does. It has the
// module list of the version under test, with Sourcebooks and the Assistant, which share the model
// server, Speech to text, and `test-module` on trial. All start uninstalled, and every job moves through its steps
// in a few seconds (see durations) and succeeds. Once `test-module` 1.0.0 is installed, 1.1.0 is
// there to update to.
//
//   FAKE_MODMAN_PORT        the port on 127.0.0.1 (default 18289)
//   FAKE_MODMAN_TOKEN_FILE  where it writes its token (Loreforge's MODMAN_TOKEN_FILE)

import { randomBytes, timingSafeEqual } from 'node:crypto'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { dirname } from 'node:path'

const port = Number(process.env.FAKE_MODMAN_PORT ?? 18289)
const tokenFile = process.env.FAKE_MODMAN_TOKEN_FILE ?? ''
if (!tokenFile) throw new Error('Set FAKE_MODMAN_TOKEN_FILE.')
const token = randomBytes(32).toString('hex')
mkdirSync(dirname(tokenFile), { recursive: true })
writeFileSync(tokenFile, `${token}\n`, { mode: 0o640 })

/** The version of Loreforge under test, whose module list this manager has. */
const workspace = readFileSync(new URL('../../Cargo.toml', import.meta.url), 'utf8')
const LOREFORGE = /^version = "([^"]+)"$/m.exec(workspace)?.[1]
if (!LOREFORGE) throw new Error('Cargo.toml has no version.')

/** The module on trial, which gets an update. */
const TRIAL = 'test-module'
const NEWER = '1.1.0'

const STEP_MS = 500
/**
 * How long a step takes. The page asks every 2 s while a job runs, so what a spec must see lasts
 * longer than that: the long downloads (their percent) and the first step of an uninstall (its note).
 */
const duration = (step) => (LONG.includes(step) ? 2500 : STEP_MS)
const LONG = ['pull', 'language_model', 'library']

/** The modules that need the shared model server, and with it a language model. */
const SHARES = ['sourcebooks', 'assistant']
function steps(key, action) {
  if (action === 'uninstall') return ['stop', 'library', 'models', 'images']
  return ['check', 'pull', 'create', 'models', ...(SHARES.includes(key) ? ['language_model'] : []), 'start']
}

/** What Loreforge's install sends: the service's token. */
const SERVICE_TOKEN = /^[A-Za-z0-9._~-]{32,256}$/

/** Each module, as the manager would show it. */
const fresh = (version) => ({
  installed: false,
  library: false,
  models: false,
  job: null,
  nextId: 1,
  first: version,
  version,
})
const modules = {
  sourcebooks: fresh('1.0.0'),
  // The Assistant has no service of its own: its version is the model server's.
  assistant: fresh('0.40.26'),
  'speech-to-text': fresh('1.0.0'),
  [TRIAL]: fresh('1.0.0'),
}

/** The other installed module that needs the model server `key` needs. */
const sharedWith = (key) =>
  SHARES.includes(key) ? SHARES.filter((other) => other !== key && modules[other].installed) : []

/** What the real manager notes on a step. */
function noteFor(key, job, name) {
  if (job.action !== 'uninstall') {
    return key === 'assistant' && name === 'models' ? { state: 'skipped', note: 'not_needed' } : undefined
  }
  if (name === 'library' && !job.deleteLibrary) return { state: 'skipped', note: 'kept' }
  if (name === 'models' && !job.deleteModels) return { state: 'skipped', note: 'kept' }
  const shared = name === 'stop' || name === 'models'
  return shared && sharedWith(key).length > 0 ? { note: 'shared' } : undefined
}

/** The job as it stands now; a job past its last step has succeeded. */
function currentJob(key) {
  const module = modules[key]
  const job = module.job
  if (!job) return null
  const names = steps(key, job.action)
  // The steps whose time is over.
  const elapsed = Date.now() - job.startedAt
  let done = 0
  let total = 0
  for (const name of names) {
    total += duration(name)
    if (total <= elapsed) done += 1
  }
  if (job.state === 'running' && done >= names.length) {
    job.state = 'succeeded'
    job.finishedAt = job.startedAt + total
    module.installed = job.action !== 'uninstall'
    if (module.installed) module.models = true
    if (module.installed && key !== 'assistant') module.library = true
    // What an install would bring next: the first version again after an uninstall.
    module.version = job.action === 'update' ? NEWER : module.first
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
      if (extra?.state === 'skipped') return { name, ...extra }
      return { name, state: 'running', ...(LONG.includes(name) ? { percent: 50 } : {}) }
    }),
    startedAt: job.startedAt,
    ...(job.finishedAt ? { finishedAt: job.finishedAt } : {}),
  }
}

/** The shared model server, with the other installed modules that need it. */
function components(key) {
  if (!SHARES.includes(key)) return []
  const running = SHARES.some((name) => modules[name].installed)
  return [{ key: 'ollama', present: running, running, gpu: false, usedBy: sharedWith(key) }]
}

/** What the manager says of a module's versions. */
function versions(key) {
  const module = modules[key]
  const listed = key === TRIAL && module.installed ? NEWER : module.first
  return {
    ...(module.installed ? { installedVersion: module.version } : {}),
    listedVersion: listed,
    updateAvailable: module.installed && module.version !== listed,
    trial: key === TRIAL,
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
    components: components(key),
    listed: versions(key),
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
  if (request.method === 'GET' && path === '/v1/release') {
    return send(response, 200, { release: { version: LOREFORGE, publishedAt: 1, modules: [] } })
  }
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
      neededBytes: { sourcebooks: 44, assistant: 29, 'speech-to-text': 11, [TRIAL]: 3 }[key] * 1024 ** 3,
      enoughSpace: true,
      existing: {
        containers: module.installed,
        image: module.installed,
        library: module.library,
        models: module.models,
      },
      components: components(key),
    })
  }
  if (request.method === 'POST' && (action === 'install' || action === 'update')) {
    const body = await readJson(request)
    // A service needs its token; the Assistant has none.
    if (key !== 'assistant' && (typeof body.token !== 'string' || !SERVICE_TOKEN.test(body.token))) {
      return error(response, 400, 'invalid_token')
    }
    if (action === 'update' && !versions(key).updateAvailable) return error(response, 409, 'up_to_date')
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
