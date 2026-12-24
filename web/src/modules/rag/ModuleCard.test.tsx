import '@/i18n'
import './i18n'

import { screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { RagNavLink } from './index'
import type { RagInstaller, RagModule } from './api/client'
import RagModuleCard from './ModuleCard'
import { ok, renderWithClient } from './testing'

const { GET, PUT, POST } = vi.hoisted(() => ({ GET: vi.fn(), PUT: vi.fn(), POST: vi.fn() }))
vi.mock('./api/fetch', () => ({ ragFetch: { GET, PUT, POST, DELETE: vi.fn() } }))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))
vi.mock('@tanstack/react-router', () => ({
  Link: ({ to, children }: { to: string; children: ReactNode }) => <a href={to}>{children}</a>,
}))

const MODULE = '/api/v1/admin/modules/sourcebooks'
const CHECK = `${MODULE}/install-check`

const stored = (present: boolean, hostFolder = false) => ({ present, hostFolder })

function installer(
  state: RagInstaller['state'],
  job?: RagInstaller['job'],
  libraryOnHost = false,
): RagInstaller {
  return {
    reachable: true,
    state,
    library: stored(true, libraryOnHost),
    models: stored(false),
    ...(job ? { job } : {}),
  }
}

const runningInstall: RagInstaller['job'] = {
  action: 'install',
  state: 'running',
  startedAt: '2026-12-07T10:00:00Z',
  steps: [
    { name: 'check', state: 'done' },
    { name: 'build', state: 'running', percent: 42 },
    { name: 'pull', state: 'pending' },
    { name: 'languageModel', state: 'pending' },
  ],
}

/** Answers the module's GET with `module`, and the pre-check with a server that has room. */
function serve(module: RagModule) {
  GET.mockImplementation((path: string) =>
    Promise.resolve(
      path === CHECK
        ? ok({
            dockerVersion: '27.3.1',
            gpu: false,
            freeBytes: 120 * 1024 ** 3,
            neededBytes: 40 * 1024 ** 3,
            enoughSpace: true,
            existing: { containers: false, image: false, library: true, models: false },
          })
        : ok(module),
    ),
  )
}

describe('the Sourcebooks card on Admin → Modules', () => {
  beforeEach(() => {
    GET.mockReset()
    PUT.mockReset()
    POST.mockReset()
  })

  it('switches the module off and shows the answer', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok({ enabled: true, configured: true }))
    PUT.mockResolvedValue(ok({ enabled: false, configured: true }))
    renderWithClient(<RagModuleCard />)
    const toggle = await screen.findByRole('switch', { name: 'Use Sourcebooks' })
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'true'))
    expect(toggle).toBeEnabled()

    await user.click(toggle)
    expect(PUT).toHaveBeenCalledWith(MODULE, { body: { enabled: false } })
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'false'))
    expect(screen.getByText('Off')).toBeInTheDocument()
  })

  it('can’t be switched on before the service is set up', async () => {
    GET.mockResolvedValue(ok({ enabled: false, configured: false }))
    renderWithClient(<RagModuleCard />)
    expect(
      await screen.findByText(/isn’t set up on this server, so the module can’t be switched on/),
    ).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'Use Sourcebooks' })).toBeDisabled()
  })

  it('can still be switched off when the service is gone', async () => {
    GET.mockResolvedValue(ok({ enabled: true, configured: false }))
    renderWithClient(<RagModuleCard />)
    const toggle = await screen.findByRole('switch', { name: 'Use Sourcebooks' })
    await waitFor(() => expect(toggle).toBeEnabled())
  })
})

describe('installing Sourcebooks with the module manager', () => {
  beforeEach(() => {
    GET.mockReset()
    PUT.mockReset()
    POST.mockReset()
  })

  it('checks the server, installs, and shows the progress', async () => {
    const user = userEvent.setup()
    serve({ enabled: false, configured: false, installer: installer('notInstalled') })
    POST.mockResolvedValue(
      ok({ enabled: false, configured: false, installer: installer('installing', runningInstall) }),
    )
    renderWithClient(<RagModuleCard />)
    expect(await screen.findByText('Not installed on this server.')).toBeInTheDocument()
    // Nothing to switch on yet.
    expect(screen.queryByRole('switch')).not.toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Install Sourcebooks' }))
    const dialog = await screen.findByRole('dialog', { name: 'Install Sourcebooks?' })
    expect(
      await within(dialog).findByText('Needs about 40 GB of disk space; 120 GB is free.'),
    ).toBeInTheDocument()
    expect(within(dialog).getByText(/No NVIDIA GPU was found/)).toBeInTheDocument()
    expect(
      within(dialog).getByText('The library already on this server is kept as it is.'),
    ).toBeInTheDocument()
    expect(GET).toHaveBeenCalledWith(CHECK)

    // The next answers show the install running.
    serve({ enabled: false, configured: false, installer: installer('installing', runningInstall) })
    await user.click(within(dialog).getByRole('button', { name: 'Install' }))
    expect(POST).toHaveBeenCalledWith(`${MODULE}/install`)
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    const steps = await screen.findByRole('list', { name: 'Steps' })
    expect(within(steps).getByText('Build the service')).toBeInTheDocument()
    expect(within(steps).getByText('running 42%')).toBeInTheDocument()
    expect(within(steps).getByText('Download the language model')).toBeInTheDocument()
    expect(screen.getByText('Installing …')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Uninstall' })).not.toBeInTheDocument()
  })

  it('won’t install without the space it needs', async () => {
    const user = userEvent.setup()
    GET.mockImplementation((path: string) =>
      Promise.resolve(
        path === CHECK
          ? ok({
              gpu: true,
              freeBytes: 5 * 1024 ** 3,
              neededBytes: 40 * 1024 ** 3,
              enoughSpace: false,
              existing: { containers: false, image: false, library: false, models: false },
            })
          : ok({ enabled: false, configured: false, installer: installer('notInstalled') }),
      ),
    )
    renderWithClient(<RagModuleCard />)
    await user.click(await screen.findByRole('button', { name: 'Install Sourcebooks' }))
    const dialog = await screen.findByRole('dialog')
    expect(await within(dialog).findByText(/There isn’t enough free disk space/)).toBeInTheDocument()
    expect(within(dialog).getByRole('button', { name: 'Install' })).toBeDisabled()
  })

  it('switches an installed module and uninstalls it, deleting only what was ticked', async () => {
    const user = userEvent.setup()
    serve({ enabled: true, configured: false, installer: installer('installed') })
    POST.mockResolvedValue(
      ok({
        enabled: false,
        configured: false,
        installer: installer('uninstalling', { ...runningInstall, action: 'uninstall', steps: [] }),
      }),
    )
    renderWithClient(<RagModuleCard />)
    const toggle = await screen.findByRole('switch', { name: 'Use Sourcebooks' })
    await waitFor(() => expect(toggle).toBeEnabled())
    expect(screen.getByText('Installed.')).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Uninstall' }))
    const dialog = await screen.findByRole('dialog', { name: 'Uninstall Sourcebooks?' })
    const library = within(dialog).getByRole('checkbox', { name: /Also delete the library/ })
    const models = within(dialog).getByRole('checkbox', { name: /Also delete the downloaded models/ })
    expect(library).not.toBeChecked()
    expect(models).not.toBeChecked()
    await user.click(library)
    await user.click(within(dialog).getByRole('button', { name: 'Uninstall' }))
    expect(POST).toHaveBeenCalledWith(`${MODULE}/uninstall`, {
      body: { deleteLibrary: true, deleteModels: false },
    })
  })

  it('offers to install again when its model server lacks the Assistant’s model', async () => {
    const user = userEvent.setup()
    const module = { enabled: true, configured: false, installer: installer('installed') }
    GET.mockImplementation((path: string) =>
      Promise.resolve(
        path === '/api/v1/rag/status'
          ? ok({
              configured: true,
              reachable: true,
              ready: true,
              llm: { enabled: true, model: 'qwen4:35b-a3b-q4_K_M', available: true, modelReady: false },
              ingest: { running: null, queued: 0 },
              maxUploadMb: 1536,
            })
          : ok(module),
      ),
    )
    POST.mockResolvedValue(
      ok({ enabled: false, configured: false, installer: installer('installing', runningInstall) }),
    )
    renderWithClient(<RagModuleCard />)
    expect(
      await screen.findByText(
        'Sourcebooks’ model server doesn’t have qwen4:35b-a3b-q4_K_M, the Assistant’s model, yet. Choose “Install again” to download it.',
      ),
    ).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Install again' }))
    expect(POST).toHaveBeenCalledWith(`${MODULE}/install`)
  })

  it('never offers to delete a library kept in a folder on the server', async () => {
    const user = userEvent.setup()
    serve({ enabled: true, configured: false, installer: installer('installed', undefined, true) })
    renderWithClient(<RagModuleCard />)
    await user.click(await screen.findByRole('button', { name: 'Uninstall' }))
    const dialog = await screen.findByRole('dialog')
    expect(within(dialog).getByRole('checkbox', { name: /Also delete the library/ })).toBeDisabled()
    expect(within(dialog).getByText(/a folder on the server, which is never deleted/)).toBeInTheDocument()
  })

  it('says why the last install failed, with what Docker printed', async () => {
    serve({
      enabled: false,
      configured: false,
      installer: installer('failed', {
        action: 'install',
        state: 'failed',
        startedAt: '2026-12-07T10:00:00Z',
        finishedAt: '2026-12-07T10:05:00Z',
        steps: [],
        error: {
          code: 'languageModelFailed',
          step: 'languageModel',
          detail: ['pull model manifest: timeout'],
        },
      }),
    })
    renderWithClient(<RagModuleCard />)
    expect(
      await screen.findByText(/The last install failed. The language model couldn’t be downloaded./),
    ).toBeInTheDocument()
    expect(screen.getByText('It stopped at: Download the language model.')).toBeInTheDocument()
    expect(screen.getByText('pull model manifest: timeout')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Install again' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Uninstall' })).toBeInTheDocument()
    // Not running, so not to be switched on.
    expect(screen.queryByRole('switch')).not.toBeInTheDocument()
  })

  it('shows the update command when the model server is too old for the language model', async () => {
    serve({
      enabled: false,
      configured: false,
      installer: installer('failed', {
        action: 'install',
        state: 'failed',
        startedAt: '2026-12-07T10:00:00Z',
        finishedAt: '2026-12-07T10:00:05Z',
        steps: [],
        error: {
          code: 'ollamaOutdated',
          step: 'check',
          detail: ['rag-ollama runs ollama/ollama:0.40.17, which is older than Ollama 0.40.18'],
        },
      }),
    })
    renderWithClient(<RagModuleCard />)
    expect(
      await screen.findByText(/older than the language model needs \(Ollama 0.40.18\)/),
    ).toBeInTheDocument()
    expect(
      screen.getByText(
        'docker compose --profile rag up -d --build --no-deps module-manager rag-ollama loreforge',
      ),
    ).toBeInTheDocument()
  })

  it('tells how to start a module manager that doesn’t answer', async () => {
    serve({ enabled: false, configured: false, installer: { reachable: false } })
    renderWithClient(<RagModuleCard />)
    expect(
      await screen.findByText(/Loreforge can’t reach the module manager on this server/),
    ).toBeInTheDocument()
    expect(screen.getByText('docker compose up -d --build')).toBeInTheDocument()
    expect(screen.getByText('docker compose logs --tail 40 module-manager loreforge')).toBeInTheDocument()
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
  })
})

describe('the sidebar link', () => {
  beforeEach(() => GET.mockReset())

  it('is there while the module is on', async () => {
    GET.mockResolvedValue(ok({ enabled: true, configured: true }))
    renderWithClient(<RagNavLink />)
    expect(await screen.findByRole('link', { name: 'Sourcebooks' })).toHaveAttribute('href', '/sourcebooks')
  })

  it('is gone while it is off', async () => {
    GET.mockResolvedValue(ok({ enabled: false, configured: true }))
    renderWithClient(<RagNavLink />)
    await waitFor(() => expect(GET).toHaveBeenCalledWith(MODULE))
    expect(screen.queryByRole('link')).not.toBeInTheDocument()
  })
})
