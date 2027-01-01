import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { ModuleInstaller } from '@/api/assistantInstaller'
import type { ModuleCheck } from '@/api/listedModules'

import { ListedModuleCard } from './ListedModuleCard'

const { GET, POST } = vi.hoisted(() => ({ GET: vi.fn(), POST: vi.fn() }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, POST, PUT: vi.fn(), DELETE: vi.fn() },
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const fail = (status: number, code: string, headers: Record<string, string> = {}) => ({
  error: { error: { code, message: code } },
  response: { ok: false, status, statusText: code, headers: new Headers(headers) } as Response,
})

const BASE = '/api/v1/admin/modules/{key}'
const KEY = { params: { path: { key: 'speech' } } }

type Versions = NonNullable<ModuleInstaller['listed']>
const versions = (overrides: Partial<Versions> = {}): Versions => ({
  listedVersion: '1.0.0',
  updateAvailable: false,
  trial: false,
  listOutdated: false,
  inUse: false,
  ...overrides,
})
const installed = (overrides: Partial<Versions> = {}) =>
  versions({ installedVersion: '1.0.0', inUse: true, ...overrides })

function installer(state: ModuleInstaller['state'], extra: Partial<ModuleInstaller> = {}): ModuleInstaller {
  return { reachable: true, state, listed: versions(), ...extra }
}

type Job = NonNullable<ModuleInstaller['job']>
const job = (action: Job['action'], state: Job['state'], extra: Partial<Job> = {}): Job => ({
  action,
  state,
  startedAt: '2026-12-26T10:00:00Z',
  steps: [
    { name: 'check', state: 'done' },
    { name: 'pull', state: 'running', percent: 42 },
    { name: 'start', state: 'pending' },
  ],
  ...extra,
})

const check = (
  extra: Partial<ModuleCheck> = {},
  needs: Partial<NonNullable<ModuleCheck['needs']>> = {},
): ModuleCheck => ({
  version: '1.0.0',
  updateAvailable: false,
  needs: {
    dockerVersion: '29.1.0',
    gpu: true,
    freeBytes: 120 * 1024 ** 3,
    neededBytes: 9 * 1024 ** 3,
    enoughSpace: true,
    existing: { containers: false, image: false, library: false, models: false },
    ...needs,
  },
  ...extra,
})

function serve(answer: ModuleInstaller) {
  GET.mockResolvedValue(ok(answer))
}

/** What each POST answers, by the last part of its path. */
function answer(replies: Record<string, unknown>) {
  POST.mockImplementation((path: string) => Promise.resolve(replies[path.slice(BASE.length + 1)]))
}

function renderCard() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <ListedModuleCard moduleKey="speech" name="Speech" />
    </QueryClientProvider>,
  )
}

describe('ListedModuleCard', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('asks for the check only on a click, then installs and shows the progress', async () => {
    const user = userEvent.setup()
    serve(installer('notInstalled'))
    answer({
      'install-check': ok(check()),
      install: ok({ reachable: true, state: 'installing', job: job('install', 'running') }),
    })
    renderCard()
    const button = await screen.findByRole('button', { name: 'Install' })
    expect(screen.getByRole('heading', { name: 'Speech' })).toBeInTheDocument()
    expect(POST).not.toHaveBeenCalled()

    await user.click(button)
    const dialog = await screen.findByRole('dialog', { name: 'Install Speech?' })
    expect(await within(dialog).findByText('Version 1.0.0.')).toBeInTheDocument()
    expect(within(dialog).getByText('Needs about 9 GB of disk space; 120 GB is free.')).toBeInTheDocument()
    expect(POST).toHaveBeenCalledTimes(1)
    expect(POST).toHaveBeenCalledWith(`${BASE}/install-check`, KEY)

    await user.click(within(dialog).getByRole('button', { name: 'Install' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(POST).toHaveBeenLastCalledWith(`${BASE}/install`, KEY)
    const steps = await screen.findByRole('list', { name: 'Steps' })
    expect(within(steps).getByText('Download the module').closest('li')).toHaveTextContent('42%')
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
  })

  it('offers an update, with both versions, and starts it', async () => {
    const user = userEvent.setup()
    serve(installer('installed', { listed: installed({ listedVersion: '1.1.0', updateAvailable: true }) }))
    answer({
      'install-check': ok(check({ version: '1.1.0', updateAvailable: true })),
      update: ok({ reachable: true, state: 'updating', job: job('update', 'running') }),
    })
    renderCard()
    expect(
      await screen.findByText('Version 1.0.0 is installed. Version 1.1.0 is available.'),
    ).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Update module' }))
    const dialog = await screen.findByRole('dialog', { name: 'Update Speech?' })
    await within(dialog).findByText('Version 1.1.0.')
    await user.click(within(dialog).getByRole('button', { name: 'Update' }))
    expect(POST).toHaveBeenLastCalledWith(`${BASE}/update`, KEY)
    expect(await screen.findByText(/Updating the module/)).toBeInTheDocument()
    expect(screen.getByText('Updating …')).toBeInTheDocument()
  })

  it('checks for a newer version when the list is older than Loreforge, and says when there is none', async () => {
    const user = userEvent.setup()
    serve(installer('installed', { listed: installed({ listOutdated: true }) }))
    answer({ 'install-check': ok(check()) })
    renderCard()
    await user.click(await screen.findByRole('button', { name: 'Check for a newer version' }))
    const dialog = await screen.findByRole('dialog')
    expect(await within(dialog).findByText('You have the newest version, 1.0.0.')).toBeInTheDocument()
    expect(within(dialog).queryByRole('button', { name: 'Update' })).not.toBeInTheDocument()
    expect(within(dialog).getAllByRole('button', { name: 'Close' }).length).toBeGreaterThan(0)
  })

  it('offers neither an update nor a check when the module is current', async () => {
    serve(installer('installed', { listed: installed() }))
    renderCard()
    expect(await screen.findByText('Version 1.0.0 is installed.')).toBeInTheDocument()
    expect(screen.getAllByRole('button').map((button) => button.textContent)).toEqual(['Uninstall'])
  })

  it('shows the command for a manager that is too old, and nothing to install', async () => {
    serve(installer('notInstalled', { listed: versions({ problem: 'managerTooOld' }) }))
    renderCard()
    expect(await screen.findByText(/needs a newer module manager/)).toBeInTheDocument()
    expect(screen.getByText('docker compose up -d --build')).toBeInTheDocument()
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
  })

  it.each([
    ['checksOff', /The host set UPDATE_CHECK=off/],
    ['noRelease', /isn’t a published release/],
    ['notListed', /doesn’t come with this module/],
    ['noImage', /this server’s processor/],
  ] as const)('says why the check found nothing to install: %s', async (problem, text) => {
    const user = userEvent.setup()
    serve(installer('notInstalled', { listed: versions({ listOutdated: true }) }))
    answer({ 'install-check': ok({ problem, updateAvailable: false } satisfies ModuleCheck) })
    renderCard()
    await user.click(await screen.findByRole('button', { name: 'Install' }))
    const dialog = await screen.findByRole('dialog')
    expect(await within(dialog).findByText(text)).toBeInTheDocument()
    expect(within(dialog).queryByRole('button', { name: 'Install' })).not.toBeInTheDocument()
  })

  it.each([
    [fail(503, 'module_list_unavailable'), /GitHub can’t be reached right now/],
    [fail(502, 'module_list_invalid'), /couldn’t be verified/],
    [fail(429, 'rate_limited', { 'Retry-After': '120' }), /Try again in 2 minutes/],
    [fail(503, 'unavailable'), /can’t reach the module manager/],
  ])('says why the check failed', async (reply, text) => {
    const user = userEvent.setup()
    serve(installer('notInstalled'))
    answer({ 'install-check': reply })
    renderCard()
    await user.click(await screen.findByRole('button', { name: 'Install' }))
    const dialog = await screen.findByRole('dialog')
    expect(await within(dialog).findByText(text)).toBeInTheDocument()
    expect(within(dialog).queryByRole('button', { name: 'Install' })).not.toBeInTheDocument()
  })

  it('does not install without enough space', async () => {
    const user = userEvent.setup()
    serve(installer('notInstalled'))
    answer({ 'install-check': ok(check({}, { enoughSpace: false, freeBytes: 1024 ** 3 })) })
    renderCard()
    await user.click(await screen.findByRole('button', { name: 'Install' }))
    const dialog = await screen.findByRole('dialog')
    expect(await within(dialog).findByText(/isn’t enough free disk space/)).toBeInTheDocument()
    expect(within(dialog).getByRole('button', { name: 'Install' })).toBeDisabled()
  })

  it('keeps the dialog open and says why when the install is refused', async () => {
    const user = userEvent.setup()
    serve(installer('notInstalled'))
    answer({ 'install-check': ok(check()), install: fail(409, 'busy') })
    renderCard()
    await user.click(await screen.findByRole('button', { name: 'Install' }))
    const dialog = await screen.findByRole('dialog')
    await within(dialog).findByText('Version 1.0.0.')
    await user.click(within(dialog).getByRole('button', { name: 'Install' }))
    expect(await within(dialog).findByText(/A module is being installed or removed/)).toBeInTheDocument()
  })

  it('says that the version before is back after a failed update, and still offers the update', async () => {
    serve(
      installer('installed', {
        listed: installed({ listedVersion: '1.1.0', updateAvailable: true }),
        job: job('update', 'failed', {
          error: { code: 'updateRolledBack', step: 'start', detail: ['exited with code 1'] },
        }),
      }),
    )
    renderCard()
    expect(await screen.findByText(/The last update failed\..*runs again/)).toBeInTheDocument()
    expect(screen.getByText('It stopped at: Start the module.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Update module' })).toBeEnabled()
  })

  it.each([
    ['failed', installed()],
    ['installed', installed({ inUse: false })],
  ] as const)('offers a repair when the module is %s but not in use', async (state, listed) => {
    const user = userEvent.setup()
    serve(installer(state, { listed }))
    answer({
      'install-check': ok(
        check({}, { existing: { containers: true, image: true, library: true, models: true } }),
      ),
    })
    renderCard()
    await user.click(await screen.findByRole('button', { name: 'Install again' }))
    const dialog = await screen.findByRole('dialog', { name: 'Install Speech?' })
    expect(await within(dialog).findByText(/already on this server is kept/)).toBeInTheDocument()
  })

  it('warns when Docker can’t keep the module apart from the server', async () => {
    serve(
      installer('installed', {
        listed: installed(),
        job: job('install', 'succeeded', {
          steps: [{ name: 'create', state: 'done', note: 'networkNotIsolated' }],
        }),
      }),
    )
    renderCard()
    expect(await screen.findByText(/older than version 28/)).toBeInTheDocument()
  })

  it('deletes data and models only when asked, and never a folder of the host’s', async () => {
    const user = userEvent.setup()
    serve(
      installer('installed', {
        listed: installed(),
        library: { present: true, hostFolder: true },
        models: { present: true, hostFolder: false },
      }),
    )
    answer({
      uninstall: ok({ reachable: true, state: 'uninstalling', job: job('uninstall', 'running') }),
    })
    renderCard()
    await user.click(await screen.findByRole('button', { name: 'Uninstall' }))
    const dialog = await screen.findByRole('dialog', { name: 'Uninstall Speech?' })
    expect(within(dialog).getByRole('checkbox', { name: /delete the module’s data/ })).toBeDisabled()
    const models = within(dialog).getByRole('checkbox', { name: /delete the downloaded models/ })
    expect(models).not.toBeChecked()
    await user.click(models)
    await user.click(within(dialog).getByRole('button', { name: 'Uninstall' }))
    expect(POST).toHaveBeenCalledWith(`${BASE}/uninstall`, {
      ...KEY,
      body: { deleteLibrary: false, deleteModels: true },
    })
    expect(await screen.findByText('Uninstalling the module.')).toBeInTheDocument()
  })

  it('says how to start the manager when it can’t be reached, or when there is none', async () => {
    serve({ reachable: false })
    const { unmount } = renderCard()
    expect(await screen.findByText(/can’t reach the module manager/)).toBeInTheDocument()
    unmount()
    GET.mockResolvedValue(fail(503, 'unavailable'))
    renderCard()
    expect(await screen.findByText('docker compose up -d --build')).toBeInTheDocument()
  })

  it('says when a module is a trial', async () => {
    serve(installer('installed', { listed: installed({ trial: true }) }))
    renderCard()
    expect(await screen.findByText(/This module is on trial/)).toBeInTheDocument()
  })
})
