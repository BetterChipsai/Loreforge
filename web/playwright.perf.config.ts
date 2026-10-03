import { resolve } from 'node:path'

import { defineConfig, devices } from '@playwright/test'

// The performance check (SPEC §12 M8, ADR-126), run by `cargo xtask perf` against a data directory
// that `seed-demo --perf` filled. Not part of the regular e2e suite.
const port = Number(process.env.PERF_PORT ?? 18090)
const baseURL = `http://127.0.0.1:${port}`
const binary =
  process.env.LOREFORGE_BIN ??
  resolve(import.meta.dirname, '../target/e2e', process.platform === 'win32' ? 'loreforge.exe' : 'loreforge')
const dataDir = process.env.PERF_DATA_DIR
if (!dataDir) throw new Error('PERF_DATA_DIR must name a data directory seeded with `seed-demo --perf`.')

export default defineConfig({
  testDir: './e2e-perf',
  workers: 1,
  fullyParallel: false,
  retries: 0,
  timeout: 600_000,
  reporter: [['list']],
  use: { baseURL, ...devices['Desktop Chrome'] },
  webServer: {
    command: `"${binary}" serve`,
    url: `${baseURL}/api/v1/health`,
    reuseExistingServer: false,
    timeout: 120_000,
    stdout: 'ignore',
    env: {
      DATA_DIR: dataDir,
      BIND_ADDR: `127.0.0.1:${port}`,
      PUBLIC_URL: baseURL,
      RUST_LOG: 'warn',
      LOREFORGE_DEV_RELAXED_RATE_LIMITS: '1',
    },
  },
})
