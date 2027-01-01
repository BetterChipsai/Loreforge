import { join, resolve } from 'node:path'

import { defineConfig } from '@playwright/test'

// The base config creates the run's empty data directory and names the server log (which the
// shared first-run setup reads); this suite reuses both, its projects and its fixtures.
import base, { serverLog } from './playwright.config'

/**
 * End-to-end tests of installing modules (ADR-163; `cargo xtask e2e-rag`, after the Sourcebooks
 * suite): the `--features rag` binary with nothing set up by hand and a fake module manager
 * (e2e-rag-install/fake-modman.mjs). Its own ports, so it never meets the other suites or a dev
 * server.
 */
const port = Number(process.env.E2E_RAG_INSTALL_PORT ?? 18288)
const modmanPort = Number(process.env.E2E_RAG_INSTALL_MODMAN_PORT ?? 18289)
const baseURL = `http://127.0.0.1:${port}`
const binary =
  process.env.LOREFORGE_BIN ??
  resolve(
    import.meta.dirname,
    '../target/e2e-rag',
    process.platform === 'win32' ? 'loreforge.exe' : 'loreforge',
  )
const dataDir = process.env.LOREFORGE_E2E_DATA_DIR ?? ''
/** Where the fake module manager writes its token for the server, as the real one does. */
const modmanTokenFile = join(dataDir, 'modman', 'token')

export default defineConfig({
  ...base,
  testDir: './e2e-rag-install',
  use: { ...base.use, baseURL },
  // The base projects: first-run setup (from e2e/), then desktop and mobile as the DM.
  projects: (base.projects ?? []).map((project) =>
    project.name === 'setup' ? { ...project, testDir: './e2e' } : project,
  ),
  webServer: [
    {
      command: 'node e2e-rag-install/fake-modman.mjs',
      url: `http://127.0.0.1:${modmanPort}/v1/health`,
      reuseExistingServer: false,
      timeout: 30_000,
      env: { FAKE_MODMAN_PORT: String(modmanPort), FAKE_MODMAN_TOKEN_FILE: modmanTokenFile },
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
        MODMAN_URL: `http://127.0.0.1:${modmanPort}`,
        MODMAN_TOKEN_FILE: modmanTokenFile,
        // A module no release has, shown only by a `dev-tools` build (listed-module.spec.ts).
        LOREFORGE_DEV_MODULE: 'test-module',
      },
    },
  ],
})
