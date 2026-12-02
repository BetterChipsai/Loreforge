import { mkdirSync, mkdtempSync, rmSync } from 'node:fs'
import { join, resolve } from 'node:path'

import { defineConfig, devices } from '@playwright/test'

/**
 * End-to-end tests of in-app updates (ADR-139, ADR-141), run by `cargo xtask e2e` after the main
 * suite with the same binary: a DM checks for an update and installs it from a fake GitHub
 * (e2e-updates/fake-github.mjs) that publishes that very binary as a signed release 9.9.9. The
 * server then restarts into it, as it would in the image. The suite starts its own server, on its
 * own empty data directory and ports, so it never meets the main suite (18080), the Sourcebooks
 * suite (18280) or a dev server (8080, 5173). The install changes the server, so this suite runs
 * once, on desktop only.
 */
const port = Number(process.env.E2E_UPDATES_PORT ?? 18380)
const fakePort = Number(process.env.E2E_UPDATES_FAKE_PORT ?? 18381)
const baseURL = `http://127.0.0.1:${port}`
const fakeGitHub = `http://127.0.0.1:${fakePort}`
const binary = resolve(
  process.env.LOREFORGE_BIN ??
    resolve(
      import.meta.dirname,
      '../target/e2e',
      process.platform === 'win32' ? 'loreforge.exe' : 'loreforge',
    ),
)

// Every run starts from an empty instance. Workers re-evaluate this file, so the directory is
// created once and handed down through the environment; the process that created it removes it
// when it exits, after Playwright has stopped the server (the install puts a copy of the binary
// and a backup in it). It lies under target/, the build's own disk: the install runs the new
// version from the data directory and needs room for it, its test and the backup, which a /tmp
// mounted noexec or a small tmpfs wouldn't give.
let root = process.env.LOREFORGE_E2E_UPDATES_ROOT
if (!root) {
  const scratch = resolve(import.meta.dirname, '../target/e2e-updates')
  mkdirSync(scratch, { recursive: true })
  const created = mkdtempSync(join(scratch, 'run-'))
  process.env.LOREFORGE_E2E_UPDATES_ROOT = created
  process.on('exit', () => rmSync(created, { recursive: true, force: true, maxRetries: 5 }))
  root = created
}
const dataDir = join(root, 'data')
mkdirSync(dataDir, { recursive: true })
// The server log, where first-run setup prints its one-time link; outside the data directory, so
// no backup takes it along.
const serverLog = join(root, 'server.log')
process.env.LOREFORGE_E2E_UPDATES_LOG = serverLog
process.env.LOREFORGE_E2E_UPDATES_FAKE = fakeGitHub

export default defineConfig({
  testDir: './e2e-updates',
  workers: 1,
  fullyParallel: false,
  forbidOnly: !!process.env.CI,
  retries: 0,
  // An install downloads, tests and backs up the wiki, then restarts the server.
  timeout: 180_000,
  reporter: [['list']],
  use: { baseURL, trace: 'retain-on-failure' },
  projects: [{ name: 'desktop', use: { ...devices['Desktop Chrome'] } }],
  webServer: [
    {
      command: 'node e2e-updates/fake-github.mjs',
      // The fake prints its release key once it listens; Playwright puts the named group in this
      // process's environment, which the server below inherits (a dev-tools build trusts it).
      // The whole key and its line end, so a line that arrives in pieces is never taken in part:
      // "Ed", an 8-byte key ID and a 32-byte key are 56 base64 characters.
      wait: { stdout: /release key (?<loreforge_dev_update_key>[A-Za-z0-9+/]{56})\r?\n/ },
      reuseExistingServer: false,
      timeout: 60_000,
      env: {
        FAKE_GITHUB_PORT: String(fakePort),
        LOREFORGE_BIN: binary,
        // The spec lets the download go on once it has seen its progress.
        FAKE_GITHUB_HOLD_MS: '20000',
      },
    },
    {
      // Redirection works in both cmd.exe and sh.
      command: `"${binary}" serve > "${serverLog}" 2>&1`,
      url: `${baseURL}/api/v1/health`,
      reuseExistingServer: false,
      timeout: 60_000,
      env: {
        DATA_DIR: dataDir,
        BIND_ADDR: `127.0.0.1:${port}`,
        // Must match the browser's origin exactly for the CSRF Origin check (ADR-030).
        PUBLIC_URL: baseURL,
        // The install's steps and the restart show in the log the spec attaches when it fails.
        RUST_LOG: 'info',
        LOREFORGE_DEV_RELAXED_RATE_LIMITS: '1',
        UPDATE_CHECK: 'manual',
        // dev-tools builds only: check and download releases here instead of GitHub.
        LOREFORGE_DEV_UPDATE_SOURCE: fakeGitHub,
      },
    },
  ],
})
