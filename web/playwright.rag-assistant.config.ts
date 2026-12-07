import { resolve } from 'node:path'

import { defineConfig } from '@playwright/test'

// The base config creates the run's empty data directory and names the server log (which the
// shared first-run setup reads); this suite reuses both, its projects and its fixtures.
import base, { serverLog } from './playwright.config'

/**
 * End-to-end test of Sourcebooks in the Assistant (ADR-154; `cargo xtask e2e-rag`, after the
 * Sourcebooks suite): the `--features rag` binary with both a fake RAG service (e2e-rag/fake-rag.mjs)
 * and a fake Ollama (e2e-assistant/fake-ollama.mjs). It is a suite of its own because with the
 * Assistant set up the Sourcebooks page has no Ask tab, which the Sourcebooks suite's specs use.
 * Its own ports, so it never meets the other suites or a dev server.
 */
const port = Number(process.env.E2E_RAG_ASSISTANT_PORT ?? 18285)
const ragPort = Number(process.env.E2E_RAG_ASSISTANT_RAG_PORT ?? 18286)
const ollamaPort = Number(process.env.E2E_RAG_ASSISTANT_OLLAMA_PORT ?? 18287)
const baseURL = `http://127.0.0.1:${port}`
const binary =
  process.env.LOREFORGE_BIN ??
  resolve(
    import.meta.dirname,
    '../target/e2e-rag',
    process.platform === 'win32' ? 'loreforge.exe' : 'loreforge',
  )
const dataDir = process.env.LOREFORGE_E2E_DATA_DIR ?? ''

/** The token the fake service expects and the server sends (at least 32 characters). */
const RAG_TOKEN = 'e2e-rag-fake-token-0123456789abcdef0123456789'

export default defineConfig({
  ...base,
  testDir: './e2e-rag-assistant',
  use: { ...base.use, baseURL },
  // The base projects: first-run setup (from e2e/), then desktop and mobile as the DM.
  projects: (base.projects ?? []).map((project) =>
    project.name === 'setup' ? { ...project, testDir: './e2e' } : project,
  ),
  webServer: [
    {
      command: 'node e2e-rag/fake-rag.mjs',
      url: `http://127.0.0.1:${ragPort}/health`,
      reuseExistingServer: false,
      timeout: 30_000,
      env: { FAKE_RAG_PORT: String(ragPort), FAKE_RAG_TOKEN: RAG_TOKEN },
    },
    {
      command: 'node e2e-assistant/fake-ollama.mjs',
      url: `http://127.0.0.1:${ollamaPort}/`,
      reuseExistingServer: false,
      timeout: 30_000,
      env: { FAKE_OLLAMA_PORT: String(ollamaPort) },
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
        RAG_URL: `http://127.0.0.1:${ragPort}`,
        RAG_TOKEN,
        RAG_MAX_UPLOAD_MB: '64',
        OLLAMA_URL: `http://127.0.0.1:${ollamaPort}`,
        ASSISTANT_MODEL: 'fake',
        ASSISTANT_CONCURRENCY: '1',
      },
    },
  ],
})
