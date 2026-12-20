import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { assistantKeys } from '@/api/assistant'
import type { ModuleInstaller } from '@/api/assistantInstaller'

import { AssistantInstaller } from './AssistantInstaller'
import { LOCAL_MODELS } from './assistantFixtures'

const { GET, POST } = vi.hoisted(() => ({ GET: vi.fn(), POST: vi.fn() }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, POST, PUT: vi.fn(), DELETE: vi.fn() },
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const fail = (status: number, code: string) => ({
  error: { error: { code, message: code } },
  response: { ok: false, status, statusText: code, headers: new Headers() } as Response,
})

const BASE = '/api/v1/admin/modules/assistant'
const CHECK = `${BASE}/install-check`

const ollama = (overrides: Partial<NonNullable<ModuleInstaller['components']>[number]> = {}) => ({
  key: 'ollama',
  present: true,
  running: true,
  image: 'ollama/ollama:0.40.22',
  outdated: false,
  gpu: true,
  onGateway: true,
  usedBy: [] as string[],
  ...overrides,
})

function installer(state: ModuleInstaller['state'], extra: Partial<ModuleInstaller> = {}): ModuleInstaller {
  return { reachable: true, state, ...extra }
}

const runningInstall: ModuleInstaller['job'] = {
  action: 'install',
  state: 'running',
  startedAt: '2026-12-07T10:00:00Z',
  steps: [
    { name: 'check', state: 'done' },
    { name: 'build', state: 'skipped', note: 'notNeeded' },
    { name: 'pull', state: 'done' },
    { name: 'create', state: 'done' },
    { name: 'models', state: 'skipped', note: 'notNeeded' },
    { name: 'languageModel', state: 'running', percent: 42 },
    { name: 'start', state: 'pending' },
  ],
}

const check = (extra: Record<string, unknown> = {}) => ({
  dockerVersion: '27.3.1',
  gpu: true,
  freeBytes: 120 * 1024 ** 3,
  neededBytes: 9 * 1024 ** 3,
  enoughSpace: true,
  existing: { containers: false, image: false, library: false, models: false },
  components: [],
  ...extra,
})

function serve(answer: ModuleInstaller, preflight: unknown = check()) {
  GET.mockImplementation((path: string) => Promise.resolve(path === CHECK ? ok(preflight) : ok(answer)))
}

function renderInstaller(
  source: 'env' | 'manager' | 'remote' | 'none' = 'none',
  modelMissing = false,
  more: { unsaved?: boolean; remote?: boolean; model?: (typeof LOCAL_MODELS)[number] } = {},
) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const view = render(
    <QueryClientProvider client={client}>
      <AssistantInstaller
        source={source}
        modelMissing={modelMissing}
        model={'model' in more ? more.model : LOCAL_MODELS[0]}
        unsaved={more.unsaved ?? false}
        remote={more.remote ?? false}
      />
    </QueryClientProvider>,
  )
  return { client, ...view }
}

describe('installing the Assistant’s model server with the module manager', () => {
  beforeEach(() => {
    GET.mockReset()
    POST.mockReset()
  })

  it('offers nothing when the host set OLLAMA_URL, and does not even ask the manager', () => {
    renderInstaller('env')
    expect(screen.getByRole('status')).toHaveTextContent(/The host set OLLAMA_URL/)
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
    expect(GET).not.toHaveBeenCalled()
  })

  it('shows the command that starts the manager, and the logs, when it does not answer', async () => {
    GET.mockResolvedValue(ok(installer(null, { reachable: false })))
    renderInstaller()
    expect(
      await screen.findByText(/Loreforge can’t reach the module manager on this server/),
    ).toBeInTheDocument()
    expect(screen.getByText('docker compose up -d --build')).toBeInTheDocument()
    expect(screen.getByText('If this message stays after that, the logs say why:')).toBeInTheDocument()
    expect(screen.getByText('docker compose logs --tail 40 module-manager loreforge')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Install the model server' })).not.toBeInTheDocument()
  })

  it('shows that command too when this server has no manager (503)', async () => {
    GET.mockResolvedValue(fail(503, 'unavailable'))
    renderInstaller()
    expect(
      await screen.findByText(/Loreforge can’t reach the module manager on this server/),
    ).toBeInTheDocument()
  })

  it('checks the server, installs, and shows the steps with their percent and notes', async () => {
    const user = userEvent.setup()
    serve(
      installer('notInstalled', { components: [ollama({ usedBy: ['sourcebooks'] })] }),
      check({
        components: [ollama({ usedBy: ['sourcebooks'] })],
        existing: { containers: true, image: true, library: false, models: true },
      }),
    )
    POST.mockResolvedValue(ok(installer('installing', { job: runningInstall })))
    renderInstaller()
    expect(await screen.findByText('Not installed on this server.')).toBeInTheDocument()
    expect(screen.getByText(/The model server is shared with Sourcebooks/)).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Install the model server' }))
    const dialog = await screen.findByRole('dialog', { name: 'Install the Assistant’s model server?' })
    expect(
      await within(dialog).findByText('Needs about 9 GB of disk space; 120 GB is free.'),
    ).toBeInTheDocument()
    expect(
      within(dialog).getByText(/A model server that runs on this server already is used as it is/),
    ).toBeInTheDocument()
    expect(
      within(dialog).getByText('An NVIDIA GPU was found, so chat answers come quickly.'),
    ).toBeInTheDocument()

    serve(installer('installing', { job: runningInstall, components: [ollama({ usedBy: ['sourcebooks'] })] }))
    await user.click(within(dialog).getByRole('button', { name: 'Install' }))
    expect(POST).toHaveBeenCalledWith(`${BASE}/install`)
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    const steps = await screen.findByRole('list', { name: 'Steps' })
    expect(
      within(steps)
        .getByText(/Download the language model/)
        .closest('li'),
    ).toHaveTextContent('42%')
    expect(
      within(steps)
        .getByText(/Build the service/)
        .closest('li'),
    ).toHaveTextContent('not needed')
    expect(screen.getByText(/Installing the Assistant’s model server/)).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Uninstall' })).not.toBeInTheDocument()
  })

  it('warns about the CPU, and blocks nothing, when there is no GPU', async () => {
    const user = userEvent.setup()
    serve(installer('notInstalled'), check({ gpu: false }))
    renderInstaller()
    await user.click(await screen.findByRole('button', { name: 'Install the model server' }))
    const dialog = await screen.findByRole('dialog')
    expect(await within(dialog).findByText(/chat answers can take minutes/)).toBeInTheDocument()
    expect(within(dialog).getByText(/Inkling 2 Mini needs about 20 GB of free memory/)).toBeInTheDocument()
    expect(within(dialog).getByText(/A smaller model, such as Gemma 4 12B/)).toBeInTheDocument()
    expect(within(dialog).getByRole('button', { name: 'Install' })).toBeEnabled()
  })

  it('names the picked model, its download and its memory in the check', async () => {
    const user = userEvent.setup()
    serve(installer('notInstalled'), check())
    renderInstaller('none', false, { model: LOCAL_MODELS[2] })
    await user.click(await screen.findByRole('button', { name: 'Install the model server' }))
    const dialog = await screen.findByRole('dialog')
    expect(
      within(dialog).getByText(/downloads Qwen 4 35B-A3B unless it is there already/),
    ).toBeInTheDocument()
    expect(
      await within(dialog).findByText(
        'Qwen 4 35B-A3B: about 34.5 GB to download, and about 40 GB of memory to run.',
      ),
    ).toBeInTheDocument()
  })

  it('waits for a changed choice to be saved before it installs', async () => {
    serve(installer('installed'))
    renderInstaller('manager', true, { unsaved: true })
    expect(await screen.findByText('Save your choice of model first.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Install again' })).toBeDisabled()
  })

  it('offers nothing to install while the model runs on another computer', async () => {
    serve(installer('notInstalled'))
    const { container } = renderInstaller('remote', false, { remote: true })
    await waitFor(() => expect(GET).toHaveBeenCalled())
    expect(screen.queryByRole('button', { name: 'Install the model server' })).not.toBeInTheDocument()
    expect(container).toBeEmptyDOMElement()
  })

  it('stops the install and shows the one-time command when the model server is outdated', async () => {
    const user = userEvent.setup()
    const old = ollama({ image: 'ollama/ollama:0.5.4', outdated: true, onGateway: false })
    serve(installer('notInstalled', { components: [old] }), check({ components: [old] }))
    renderInstaller()
    // The card shows it before anyone clicks.
    const alert = await screen.findByText(/The model server was made before the Assistant/)
    expect(alert).toBeInTheDocument()
    const commands = screen.getAllByText(/up -d --build --no-deps module-manager rag-ollama loreforge/)
    expect(commands).toHaveLength(2)
    for (const command of commands) {
      expect(command.textContent).toContain('up -d')
      expect(command.textContent).toContain('--no-deps')
      expect(command.textContent).toContain('--profile rag up -d --build --no-deps')
      expect(command.textContent).not.toContain('--profile modules')
    }
    expect(commands[1]?.textContent).toContain('-f docker-compose.yml -f modules/dnd-rag/compose.gpu.yml')

    await user.click(screen.getByRole('button', { name: 'Install the model server' }))
    const dialog = await screen.findByRole('dialog')
    await within(dialog).findByText(/Needs about/)
    expect(within(dialog).getByRole('button', { name: 'Install' })).toBeDisabled()
  })

  it('says when the model server runs without the GPU', async () => {
    serve(installer('installed', { components: [ollama({ gpu: false })] }))
    renderInstaller('manager')
    expect(await screen.findByText(/The model server runs without the GPU/)).toBeInTheDocument()
  })

  it('shows why an install failed, with the command when the server was outdated', async () => {
    serve(
      installer('failed', {
        job: {
          action: 'install',
          state: 'failed',
          startedAt: '2026-12-07T10:00:00Z',
          steps: [{ name: 'check', state: 'failed' }],
          error: { code: 'ollamaOutdated', step: 'check', detail: ['ollama/ollama:0.40.17'] },
        },
      }),
    )
    renderInstaller()
    expect(await screen.findByText(/The last install failed/)).toBeInTheDocument()
    expect(screen.getByText(/older than the language model needs \(Ollama 0.40.18\)/)).toBeInTheDocument()
    expect(screen.getByText(/The model server was made before the Assistant/)).toBeInTheDocument()
  })

  it('keeps the shared model server and its models on an uninstall while Sourcebooks uses it', async () => {
    const user = userEvent.setup()
    serve(installer('installed', { components: [ollama({ usedBy: ['sourcebooks'] })] }))
    POST.mockResolvedValue(
      ok(
        installer('uninstalling', {
          job: { ...runningInstall, action: 'uninstall', steps: [{ name: 'stop', state: 'running' }] },
        }),
      ),
    )
    renderInstaller('manager')
    await user.click(await screen.findByRole('button', { name: 'Uninstall' }))
    const dialog = await screen.findByRole('dialog', { name: 'Uninstall the Assistant’s model server?' })
    const models = within(dialog).getByRole('checkbox', { name: /Also delete the downloaded models/ })
    expect(models).toBeDisabled()
    expect(within(dialog).getByText(/Sourcebooks still uses the model server/)).toBeInTheDocument()
    await user.click(within(dialog).getByRole('button', { name: 'Uninstall' }))
    expect(POST).toHaveBeenCalledWith(`${BASE}/uninstall`, { body: { deleteModels: false } })
  })

  it('lets the models go with an uninstall when nothing else uses the model server', async () => {
    const user = userEvent.setup()
    serve(installer('installed', { components: [ollama()] }))
    POST.mockResolvedValue(ok(installer('uninstalling')))
    renderInstaller('manager')
    await user.click(await screen.findByRole('button', { name: 'Uninstall' }))
    const dialog = await screen.findByRole('dialog')
    const models = within(dialog).getByRole('checkbox', { name: /Also delete the downloaded models/ })
    expect(models).toBeEnabled()
    await user.click(models)
    await user.click(within(dialog).getByRole('button', { name: 'Uninstall' }))
    expect(POST).toHaveBeenCalledWith(`${BASE}/uninstall`, { body: { deleteModels: true } })
  })

  it('offers to install again after a failure', async () => {
    const user = userEvent.setup()
    serve(installer('failed'))
    POST.mockResolvedValue(ok(installer('installing', { job: runningInstall })))
    renderInstaller()
    await user.click(await screen.findByRole('button', { name: 'Install again' }))
    expect(POST).toHaveBeenCalledWith(`${BASE}/install`)
  })

  it('offers to install again when the model is missing, and not when it is there', async () => {
    const user = userEvent.setup()
    serve(installer('installed', { components: [ollama()] }))
    POST.mockResolvedValue(ok(installer('installing', { job: runningInstall })))
    const { unmount } = renderInstaller('manager')
    expect(await screen.findByRole('button', { name: 'Uninstall' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Install again' })).not.toBeInTheDocument()
    unmount()
    renderInstaller('manager', true)
    await user.click(await screen.findByRole('button', { name: 'Install again' }))
    expect(POST).toHaveBeenCalledWith(`${BASE}/install`)
  })

  it('says a job is running and refuses nothing else while it does', async () => {
    serve(installer('installing', { job: runningInstall }))
    renderInstaller()
    expect(await screen.findByRole('list', { name: 'Steps' })).toBeInTheDocument()
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
  })

  it('reads the Assistant’s status again when a job ends', async () => {
    serve(installer('installing', { job: runningInstall }))
    const { client } = renderInstaller()
    await screen.findByRole('list', { name: 'Steps' })
    const invalidate = vi.spyOn(client, 'invalidateQueries')
    serve(installer('installed', { components: [ollama()] }))
    await client.invalidateQueries({ queryKey: assistantKeys.installer({ key: 'dm' }) })
    await waitFor(() =>
      expect(invalidate).toHaveBeenCalledWith({ queryKey: assistantKeys.all({ key: 'dm' }) }),
    )
    expect(await screen.findByText('Installed.')).toBeInTheDocument()
  })
})
