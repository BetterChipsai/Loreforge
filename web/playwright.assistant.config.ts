import { resolve } from 'node:path'

import { defineConfig } from '@playwright/test'

// The base config creates the run's empty data directory and names the server log (which the
// shared first-run setup reads); this suite reuses both, its projects and its fixtures.
import base, { serverLog } from './playwright.config'

/**
 * End-to-end tests of the built-in assistant (`cargo xtask e2e`, after the main suite and the update suite): the base server binary with `OLLAMA_URL` pointing at a fake Ollama
 * (e2e-assistant/fake-ollama.mjs) that calls the wiki's tools and streams a deterministic answer.
 * Its own ports, so it never meets the main suite (18080), the Sourcebooks suite (18280), the
 * update suite (18380) or a dev server (8080, 5173).
 */
const port = Number(process.env.E2E_ASSISTANT_PORT ?? 18480)
const fakePort = Number(process.env.E2E_ASSISTANT_FAKE_PORT ?? 18481)
const baseURL = `http://127.0.0.1:${port}`
const binary =
  process.env.LOREFORGE_BIN ??
  resolve(import.meta.dirname, '../target/e2e', process.platform === 'win32' ? 'loreforge.exe' : 'loreforge')
const dataDir = process.env.LOREFORGE_E2E_DATA_DIR ?? ''
process.env.LOREFORGE_E2E_ASSISTANT_FAKE = `http://127.0.0.1:${fakePort}`

export default defineConfig({
  ...base,
  testDir: './e2e-assistant',
  use: { ...base.use, baseURL },
  // The base projects: first-run setup (from e2e/), then desktop and mobile as the DM.
  projects: (base.projects ?? []).map((project) =>
    project.name === 'setup' ? { ...project, testDir: './e2e' } : project,
  ),
  webServer: [
    {
      command: 'node e2e-assistant/fake-ollama.mjs',
      url: `http://127.0.0.1:${fakePort}/`,
      reuseExistingServer: false,
      timeout: 30_000,
      env: { FAKE_OLLAMA_PORT: String(fakePort) },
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
        PUBLIC_URL: baseURL,
        RUST_LOG: 'warn',
        LOREFORGE_DEV_RELAXED_RATE_LIMITS: '1',
        OLLAMA_URL: `http://127.0.0.1:${fakePort}`,
        ASSISTANT_MODEL: 'fake',
        ASSISTANT_CONCURRENCY: '1',
      },
    },
  ],
})
