import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

import { defineConfig, devices } from '@playwright/test'

const port = Number(process.env.E2E_PORT ?? 18080)
const baseURL = `http://127.0.0.1:${port}`
const binary =
  process.env.LOREFORGE_BIN ??
  resolve(import.meta.dirname, '../target/e2e', process.platform === 'win32' ? 'loreforge.exe' : 'loreforge')
// Every run starts from an empty instance.
const dataDir = mkdtempSync(join(tmpdir(), 'loreforge-e2e-'))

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
    { name: 'desktop', use: { ...devices['Desktop Chrome'] } },
    { name: 'mobile', use: { ...devices['Pixel 7'] } },
  ],
  webServer: {
    command: `"${binary}" serve`,
    url: `${baseURL}/api/v1/health`,
    reuseExistingServer: false,
    timeout: 60_000,
    stdout: 'ignore',
    stderr: 'pipe',
    env: {
      DATA_DIR: dataDir,
      BIND_ADDR: `127.0.0.1:${port}`,
      // Must match the browser's origin exactly for the CSRF Origin check (ADR-030).
      PUBLIC_URL: baseURL,
      RUST_LOG: 'warn',
    },
  },
})
