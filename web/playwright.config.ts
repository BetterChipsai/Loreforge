import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

import { defineConfig, devices } from '@playwright/test'

const port = Number(process.env.E2E_PORT ?? 18080)
const baseURL = `http://127.0.0.1:${port}`
const binary =
  process.env.LOREFORGE_BIN ??
  resolve(import.meta.dirname, '../target/e2e', process.platform === 'win32' ? 'loreforge.exe' : 'loreforge')

// Every run starts from an empty instance. Workers re-evaluate this file, so the directory is
// created once and handed down through the environment.
const dataDir = process.env.LOREFORGE_E2E_DATA_DIR ?? mkdtempSync(join(tmpdir(), 'loreforge-e2e-'))
process.env.LOREFORGE_E2E_DATA_DIR = dataDir
// The server log, where first-run setup prints its one-time link.
export const serverLog = join(dataDir, 'server.log')
process.env.LOREFORGE_E2E_LOG = serverLog
export const dmState = resolve(import.meta.dirname, 'e2e/.auth/dm.json')

export default defineConfig({
  testDir: './e2e',
  // The tests share one server and database, so they run one at a time.
  workers: 1,
  fullyParallel: false,
  forbidOnly: !!process.env.CI,
  retries: 0,
  reporter: [['list']],
  use: {
    baseURL,
    trace: 'retain-on-failure',
  },
  projects: [
    {
      name: 'setup',
      testMatch: /.*\.setup\.ts/,
      use: { ...devices['Desktop Chrome'] },
    },
    {
      name: 'desktop',
      testIgnore: /.*\.setup\.ts/,
      dependencies: ['setup'],
      use: { ...devices['Desktop Chrome'], storageState: dmState },
    },
    {
      name: 'mobile',
      testIgnore: /.*\.setup\.ts/,
      dependencies: ['setup'],
      use: { ...devices['Pixel 7'], storageState: dmState },
    },
  ],
  webServer: {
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
      RUST_LOG: 'warn',
      // Every browser shares 127.0.0.1; the Rust tests cover the limits themselves (dev-tools build).
      LOREFORGE_DEV_RELAXED_RATE_LIMITS: '1',
    },
  },
})
