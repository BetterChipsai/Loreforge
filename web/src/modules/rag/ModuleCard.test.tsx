import '@/i18n'
import './i18n'

import { screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { ModuleCheck, ModuleInstaller } from '@/api/listedModules'

import { RagNavLink } from './index'
import type { RagModule, RagStatus } from './api/client'
import RagModuleCard from './ModuleCard'
import { fail, ok, renderWithClient, status } from './testing'

const { GET, PUT, POST } = vi.hoisted(() => ({ GET: vi.fn(), PUT: vi.fn(), POST: vi.fn() }))
vi.mock('./api/fetch', () => ({ ragFetch: { GET, PUT, POST, DELETE: vi.fn() } }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, PUT, POST, DELETE: vi.fn() },
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))
vi.mock('@tanstack/react-router', () => ({
  Link: ({ to, children }: { to: string; children: ReactNode }) => <a href={to}>{children}</a>,
}))

const MODULE = '/api/v1/admin/modules/sourcebooks'
const BASE = '/api/v1/admin/modules/{key}'
const KEY = { params: { path: { key: 'sourcebooks' } } }

const installer = (
  state: ModuleInstaller['state'],
  extra: Partial<ModuleInstaller> = {},
): ModuleInstaller => ({
  reachable: true,
  state,
  library: { present: true, hostFolder: false },
  models: { present: false, hostFolder: false },
  listed: { listedVersion: '1.0.0', updateAvailable: false, trial: false, listOutdated: false, inUse: true },
  ...extra,
})

const check: ModuleCheck = {
  version: '1.0.0',
  updateAvailable: false,
  needs: {
    gpu: false,
    freeBytes: 120 * 1024 ** 3,
    neededBytes: 40 * 1024 ** 3,
    enoughSpace: true,
    existing: { containers: false, image: false, library: true, models: false },
  },
}

/** Answers the module, its installer and its status, each by its path. */
function serve(module: RagModule, of?: unknown, library: Partial<RagStatus> = {}) {
  GET.mockImplementation((path: string) => {
    if (path === MODULE) return Promise.resolve(ok(module))
    if (path === `${BASE}/installer`) return Promise.resolve(of)
    return Promise.resolve(ok({ ...status, ...library }))
  })
}

beforeEach(() => {
  vi.clearAllMocks()
})

describe('the Sourcebooks card on Admin → Modules', () => {
  it('switches a service set up by hand off, and has nothing to install', async () => {
    const user = userEvent.setup()
    serve({ enabled: true, configured: true })
    PUT.mockImplementation(() => {
      serve({ enabled: false, configured: true })
      return Promise.resolve(ok({ enabled: false, configured: true }))
    })
    renderWithClient(<RagModuleCard />)
    const toggle = await screen.findByRole('switch', { name: 'Use Sourcebooks' })
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'true'))
    expect(toggle).toBeEnabled()

    await user.click(toggle)
    expect(PUT).toHaveBeenCalledWith(MODULE, { body: { enabled: false } })
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'false'))
    expect(screen.getByText('Off')).toBeInTheDocument()
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
    expect(GET).not.toHaveBeenCalledWith(`${BASE}/installer`, KEY)
  })

  it('can’t be switched on without a module manager or a service', async () => {
    serve({ enabled: false, configured: false }, fail(503, 'unavailable'))
    renderWithClient(<RagModuleCard />)
    expect(
      await screen.findByText(/isn’t set up on this server, so the module can’t be switched on/),
    ).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'Use Sourcebooks' })).toBeDisabled()
  })

  it('can still be switched off when the service is gone', async () => {
    serve({ enabled: true, configured: false }, ok(installer('notInstalled')))
    renderWithClient(<RagModuleCard />)
    const toggle = await screen.findByRole('switch', { name: 'Use Sourcebooks' })
    await waitFor(() => expect(toggle).toBeEnabled())
  })

  it('tells how to start a module manager that doesn’t answer', async () => {
    serve({ enabled: false, configured: false }, ok({ reachable: false }))
    renderWithClient(<RagModuleCard />)
    expect(
      await screen.findByText(/Loreforge can’t reach the module manager on this server/),
    ).toBeInTheDocument()
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
  })
})

describe('installing Sourcebooks', () => {
  it('checks the server, installs, and shows the progress', async () => {
    const user = userEvent.setup()
    serve({ enabled: false, configured: false }, ok(installer('notInstalled')))
    POST.mockImplementation((path: string) =>
      Promise.resolve(
        ok(
          path.endsWith('check')
            ? check
            : installer('installing', {
                job: {
                  action: 'install',
                  state: 'running',
                  startedAt: '2027-01-01T10:00:00Z',
                  steps: [
                    { name: 'pull', state: 'running', percent: 42 },
                    { name: 'languageModel', state: 'pending' },
                  ],
                },
              }),
        ),
      ),
    )
    renderWithClient(<RagModuleCard />)
    expect(await screen.findByText('Not installed on this server.')).toBeInTheDocument()
    // Nothing to switch on yet.
    expect(screen.queryByRole('switch')).not.toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Install Sourcebooks' }))
    const dialog = await screen.findByRole('dialog', { name: 'Install Sourcebooks?' })
    expect(within(dialog).getByText(/This downloads Sourcebooks with its search models/)).toBeInTheDocument()
    expect(
      await within(dialog).findByText('Needs about 40 GB of disk space; 120 GB is free.'),
    ).toBeInTheDocument()
    await user.click(within(dialog).getByRole('button', { name: 'Install' }))
    expect(POST).toHaveBeenLastCalledWith(`${BASE}/install`, KEY)
    const steps = await screen.findByRole('list', { name: 'Steps' })
    expect(within(steps).getByText('running 42%')).toBeInTheDocument()
    expect(within(steps).getByText('Download the language model')).toBeInTheDocument()
  })

  it('uninstalls, deleting the library only when that was ticked', async () => {
    const user = userEvent.setup()
    serve({ enabled: true, configured: false }, ok(installer('installed')))
    POST.mockResolvedValue(ok(installer('uninstalling')))
    renderWithClient(<RagModuleCard />)
    await user.click(await screen.findByRole('button', { name: 'Uninstall' }))
    const dialog = await screen.findByRole('dialog', { name: 'Uninstall Sourcebooks?' })
    const library = within(dialog).getByRole('checkbox', { name: /Also delete the library/ })
    expect(library).not.toBeChecked()
    await user.click(library)
    await user.click(within(dialog).getByRole('button', { name: 'Uninstall' }))
    expect(POST).toHaveBeenCalledWith(`${BASE}/uninstall`, {
      ...KEY,
      body: { deleteLibrary: true, deleteModels: false },
    })
    // Not to be switched while it goes.
    await waitFor(() => expect(screen.getByRole('switch')).toBeDisabled())
  })

  it('offers to install again when its model server lacks the Assistant’s model', async () => {
    serve({ enabled: true, configured: false }, ok(installer('installed')), {
      llm: { enabled: true, model: 'qwen4:35b-a3b-q4_K_M', available: true, modelReady: false },
    })
    renderWithClient(<RagModuleCard />)
    expect(
      await screen.findByText(
        'Sourcebooks’ model server doesn’t have qwen4:35b-a3b-q4_K_M, the Assistant’s model, yet. Choose “Install again” to download it.',
      ),
    ).toBeInTheDocument()
    expect(await screen.findByRole('button', { name: 'Install again' })).toBeEnabled()
  })

  it('says that it waits for its update when it doesn’t fit this Loreforge', async () => {
    serve(
      { enabled: true, configured: false },
      ok(
        installer('installed', {
          listed: {
            installedVersion: '1.0.0',
            listedVersion: '2.0.0',
            updateAvailable: true,
            trial: false,
            listOutdated: false,
            inUse: true,
          },
        }),
      ),
      { ready: false, outdated: true },
    )
    renderWithClient(<RagModuleCard />)
    expect(await screen.findByText(/so Sourcebooks is paused\. Choose “Update module”/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Update module' })).toBeEnabled()
  })

  it('asks the host to update a service set up by hand', async () => {
    serve({ enabled: true, configured: true }, undefined, { ready: false, outdated: true })
    renderWithClient(<RagModuleCard />)
    expect(
      await screen.findByText(/The Sourcebooks service you run yourself doesn’t fit/),
    ).toBeInTheDocument()
  })
})

describe('the sidebar link', () => {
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
