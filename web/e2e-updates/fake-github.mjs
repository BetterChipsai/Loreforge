// A fake of GitHub's releases for the update end-to-end tests (playwright.updates.config.ts): a
// dependency-free Node HTTP server that publishes the Loreforge binary under test as release 9.9.9,
// signed with a throwaway key, at the addresses the server builds from
// LOREFORGE_DEV_UPDATE_SOURCE (crates/server/src/update/github.rs):
//
//   GET  /repos/<repository>/releases/latest            the latest release (tag_name), with an ETag
//                                                        that If-None-Match answers with 304
//   GET  /<repository>/releases/download/v9.9.9/<file>  a redirect to /release-assets/v9.9.9/<file>,
//                                                        as GitHub redirects to its file host
//   GET  /release-assets/v9.9.9/<file>                  loreforge-release.json, its .minisig and the
//                                                        gzipped binary
//   GET  /control/release                               the version and notes it publishes (for the
//                                                        spec)
//   POST /control/continue                              lets a held download finish
//
// At startup it creates the key with node:crypto, gzips a copy of LOREFORGE_BIN and signs the
// manifest as `minisign -S -t "loreforge-release 9.9.9"` does: algorithm "ED", Ed25519 over the
// BLAKE2b-512 hash of the file, and a global signature over that signature followed by the trusted
// comment (the format minisign-verify reads, prehashed only, ADR-140). It then prints the public
// key; the Playwright config reads it from that line into LOREFORGE_DEV_UPDATE_KEY, which a
// dev-tools build trusts. Nothing is written to disk.
//
//   FAKE_GITHUB_PORT     the port on 127.0.0.1 (default 18381)
//   LOREFORGE_BIN        the binary to publish (required)
//   FAKE_GITHUB_HOLD_MS  how long the binary's download pauses halfway, unless POST /control/continue
//                        comes first, so a browser test sees its progress (default 0: no pause). Keep
//                        it under the server's 30 s wait for the next bytes.

import { createHash, generateKeyPairSync, randomBytes, sign } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { gzipSync } from 'node:zlib'

const port = Number(process.env.FAKE_GITHUB_PORT ?? 18381)
const binaryPath = process.env.LOREFORGE_BIN
const holdMs = Number(process.env.FAKE_GITHUB_HOLD_MS ?? 0)
if (!binaryPath) throw new Error('Set LOREFORGE_BIN to the binary to publish.')

const VERSION = '9.9.9'
const TAG = `v${VERSION}`
const NOTES = [
  `Version ${VERSION}, published for the end-to-end tests.`,
  '',
  '- Signed with a throwaway key.',
  '- <b>Shown as text</b>, never as markup.',
  // One long word, which must wrap rather than widen the page on a phone.
  '- Full changelog: https://github.com/BetterChipsai/Loreforge/compare/v0.2.0...v9.9.9-a-long-unbroken-address',
].join('\n')

// ---- what the server expects, read from its sources so the two never drift ------------------

const server = new URL('../../crates/server/src/', import.meta.url)
/** The value of `pub const <name>: <type> = <value>;` in a Rust source file. */
function rustConst(file, name) {
  const source = readFileSync(new URL(file, server), 'utf8')
  const found = new RegExp(`pub const ${name}: [^=]+= "?([^";]+)"?;`).exec(source)
  if (!found) throw new Error(`No ${name} in crates/server/src/${file}`)
  return found[1]
}
const REPOSITORY = rustConst('update/github.rs', 'REPOSITORY')
const RUNTIME = rustConst('version.rs', 'RUNTIME')
const LAUNCHER_FORMAT = Number(rustConst('version.rs', 'LAUNCHER_FORMAT'))

/**
 * The release target of a Linux glibc build on this machine's architecture (version::TARGET).
 * Elsewhere (Windows, macOS) the server has no target, finds no binary for itself in the release
 * and says it can't install one; the manifest still names a Linux target, as a real release does.
 */
const TARGET = process.arch === 'arm64' ? 'aarch64-linux-gnu' : 'x86_64-linux-gnu'

// ---- the release ------------------------------------------------------------------------------

const { privateKey, publicKey } = generateKeyPairSync('ed25519')
const keyId = randomBytes(8)
const rawPublicKey = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url')
/** As `minisign -P` takes it: "Ed", the key ID, the Ed25519 key. */
const PUBLIC_KEY = Buffer.concat([Buffer.from('Ed'), keyId, rawPublicKey]).toString('base64')

/** A minisign signature of `data`, prehashed, with `trustedComment`. */
function minisign(data, trustedComment) {
  const signature = sign(null, createHash('blake2b512').update(data).digest(), privateKey)
  const global = sign(null, Buffer.concat([signature, Buffer.from(trustedComment)]), privateKey)
  return [
    'untrusted comment: signature from a throwaway key of the end-to-end tests',
    Buffer.concat([Buffer.from('ED'), keyId, signature]).toString('base64'),
    `trusted comment: ${trustedComment}`,
    global.toString('base64'),
    '',
  ].join('\n')
}

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex')

const binary = readFileSync(binaryPath)
const gz = gzipSync(binary, { level: 1 })
const GZ_FILE = `loreforge-${VERSION}-${TARGET}.gz`
const MANIFEST = Buffer.from(
  JSON.stringify(
    {
      format: 'loreforge-release',
      formatVersion: 1,
      version: VERSION,
      tag: TAG,
      publishedAt: Date.UTC(2026, 10, 1, 12),
      notes: NOTES,
      runtime: RUNTIME,
      requiresLauncher: LAUNCHER_FORMAT,
      sourcebooksContract: 1,
      imageRequired: { base: null, rag: null },
      assets: [
        {
          target: TARGET,
          variant: 'base',
          file: GZ_FILE,
          size: gz.length,
          sha256: sha256(gz),
          binarySize: binary.length,
          binarySha256: sha256(binary),
        },
      ],
      keyEndorsements: [],
    },
    null,
    2,
  ),
)
const FILES = new Map([
  ['loreforge-release.json', MANIFEST],
  ['loreforge-release.json.minisig', Buffer.from(minisign(MANIFEST, `loreforge-release ${VERSION}`))],
  [GZ_FILE, gz],
])
const LATEST = Buffer.from(JSON.stringify({ tag_name: TAG, draft: false, prerelease: false }))
const LATEST_ETAG = `"${sha256(LATEST).slice(0, 16)}"`

// ---- the held download ------------------------------------------------------------------------

let released = holdMs <= 0
const waiting = new Set()
function release() {
  released = true
  for (const resume of waiting) resume()
  waiting.clear()
}
/** Waits until the download may go on: POST /control/continue, or `holdMs` at most. */
function held() {
  if (released) return Promise.resolve()
  return new Promise((resume) => {
    const timer = setTimeout(() => {
      waiting.delete(done)
      resume()
    }, holdMs)
    function done() {
      clearTimeout(timer)
      resume()
    }
    waiting.add(done)
  })
}

// ---- answers ----------------------------------------------------------------------------------

function send(response, status, body = Buffer.alloc(0), headers = {}) {
  response.writeHead(status, { 'Content-Length': body.length, ...headers })
  response.end(body)
}

const json = (value) => [Buffer.from(JSON.stringify(value)), { 'Content-Type': 'application/json' }]

async function download(response, bytes) {
  const headers = { 'Content-Type': 'application/octet-stream', 'Content-Length': bytes.length }
  if (bytes !== gz) return send(response, 200, bytes, headers)
  response.writeHead(200, headers)
  const half = Math.floor(bytes.length / 2)
  response.write(bytes.subarray(0, half))
  await held()
  response.end(bytes.subarray(half))
}

async function handle(request, response) {
  const path = new URL(request.url ?? '/', 'http://localhost').pathname
  if (request.method === 'GET' && path === '/health') return send(response, 200, ...json({ status: 'ok' }))
  if (request.method === 'GET' && path === '/control/release') {
    return send(response, 200, ...json({ version: VERSION, notes: NOTES }))
  }
  if (request.method === 'POST' && path === '/control/continue') {
    release()
    return send(response, 204)
  }
  if (request.method !== 'GET') return send(response, 405)
  if (path === `/repos/${REPOSITORY}/releases/latest`) {
    if (request.headers['if-none-match'] === LATEST_ETAG)
      return send(response, 304, undefined, { ETag: LATEST_ETAG })
    return send(response, 200, LATEST, { 'Content-Type': 'application/json', ETag: LATEST_ETAG })
  }
  const downloadPrefix = `/${REPOSITORY}/releases/download/${TAG}/`
  if (path.startsWith(downloadPrefix) && FILES.has(path.slice(downloadPrefix.length))) {
    const file = path.slice(downloadPrefix.length)
    return send(response, 302, undefined, { Location: `/release-assets/${TAG}/${file}` })
  }
  const assetPrefix = `/release-assets/${TAG}/`
  if (path.startsWith(assetPrefix) && FILES.has(path.slice(assetPrefix.length))) {
    return download(response, FILES.get(path.slice(assetPrefix.length)))
  }
  return send(response, 404, ...json({ message: 'Not Found' }))
}

createServer((request, response) => {
  handle(request, response).catch((failure) => {
    console.error('fake-github:', failure)
    if (!response.headersSent) send(response, 500)
    else response.destroy()
  })
}).listen(port, '127.0.0.1', () => {
  // The Playwright config waits for this line and reads the key from it.
  console.log(`fake GitHub on http://127.0.0.1:${port} publishes ${TAG}, release key ${PUBLIC_KEY}`)
})
