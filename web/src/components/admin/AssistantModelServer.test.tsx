import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { AssistantModule } from '@/api/assistantModule'
import type { ModuleCheck, ModuleInstaller } from '@/api/listedModules'

import { AssistantCard } from './AssistantCard'
import { assistantModule, handSetLocal } from './assistantFixtures'

const { GET, POST } = vi.hoisted(() => ({ GET: vi.fn(), POST: vi.fn() }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, POST, PUT: vi.fn(), DELETE: vi.fn() },
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const MODULE = '/api/v1/admin/modules/assistant'
const BASE = '/api/v1/admin/modules/{key}'
const KEY = { params: { path: { key: 'assistant' } } }

const listed = { updateAvailable: false, trial: false, listOutdated: false, inUse: true }
const server = (usedBy: string[] = []) => ({ key: 'ollama', present: true, running: true, gpu: true, usedBy })
const notInstalled: ModuleInstaller = { reachable: true, state: 'notInstalled', listed }
const installed = (usedBy: string[] = []): ModuleInstaller => ({
  reachable: true,
  state: 'installed',
  models: { present: true, hostFolder: false },
  components: [server(usedBy)],
  listed: { ...listed, installedVersion: '0.40.22', listedVersion: '0.40.22' },
})

function serve(local: Partial<AssistantModule['local']>, installer: ModuleInstaller) {
  GET.mockImplementation((path: string) =>
    Promise.resolve(ok(path === MODULE ? assistantModule({ local }) : installer)),
  )
}

const check = (gpu: boolean): ModuleCheck => ({
  version: '0.40.22',
  updateAvailable: false,
  needs: {
    gpu,
    freeBytes: 120 * 1024 ** 3,
    neededBytes: 40 * 1024 ** 3,
    enoughSpace: true,
    existing: { containers: false, image: false, library: false, models: false },
    components: [{ ...server(['sourcebooks']), gpu }],
  },
})

function renderCard() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <AssistantCard />
    </QueryClientProvider>,
  )
}

describe('the Assistant’s model server', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('names the picked model, its download and its memory in the check, and installs', async () => {
    const user = userEvent.setup()
    serve({}, notInstalled)
    POST.mockImplementation((path: string) =>
      Promise.resolve(ok(path.endsWith('check') ? check(false) : { reachable: true, state: 'installing' })),
    )
    renderCard()
    await user.click(await screen.findByRole('button', { name: 'Install the model server' }))
    const dialog = await screen.findByRole('dialog', { name: 'Install the Assistant’s model server?' })
    expect(
      within(dialog).getByText(/downloads Inkling 2 Mini unless it is there already/),
    ).toBeInTheDocument()
    expect(await within(dialog).findByText(/^Inkling 2 Mini: about .* to download/)).toBeInTheDocument()
    expect(
      within(dialog).getByText('The model server is shared with other modules: Sourcebooks.'),
    ).toBeInTheDocument()
    // Without a GPU it warns, and blocks nothing.
    expect(within(dialog).getByText(/Inkling 2 Mini needs about .* of free memory/)).toBeInTheDocument()
    await user.click(within(dialog).getByRole('button', { name: 'Install' }))
    expect(POST).toHaveBeenLastCalledWith(`${BASE}/install`, KEY)
  })

  it('waits for a changed choice to be saved before it installs', async () => {
    const user = userEvent.setup()
    serve({}, notInstalled)
    renderCard()
    const install = await screen.findByRole('button', { name: 'Install the model server' })
    expect(install).toBeEnabled()
    await user.click(screen.getByRole('radio', { name: /another computer/i }))
    expect(install).toBeDisabled()
    expect(screen.getByText('Save your choice of model first.')).toBeInTheDocument()
  })

  it('downloads a missing model by installing again', async () => {
    serve({ ...handSetLocal, source: 'manager', host: 'mod-ollama:11434', modelReady: false }, installed())
    renderCard()
    expect(await screen.findByRole('button', { name: 'Install again' })).toBeEnabled()
  })

  it('only offers to remove what is here while the model runs on another computer', async () => {
    const remote = { ...handSetLocal, source: 'remote', remoteUrl: 'http://10.0.0.7:11434' } as const
    serve(remote, notInstalled)
    const { unmount } = renderCard()
    await screen.findByText(/on another computer\.$/)
    await waitFor(() => expect(GET).toHaveBeenCalledWith(`${BASE}/installer`, KEY))
    expect(screen.queryByText('Not installed on this server.')).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /^Install/ })).not.toBeInTheDocument()
    unmount()

    serve({ ...remote, modelReady: false }, installed())
    renderCard()
    expect(await screen.findByRole('button', { name: 'Uninstall' })).toBeEnabled()
    expect(screen.queryByRole('button', { name: /^Install/ })).not.toBeInTheDocument()
  })

  it('deletes the models with an uninstall only when nothing else uses the model server', async () => {
    const user = userEvent.setup()
    const local = { ...handSetLocal, source: 'manager', host: 'mod-ollama:11434' } as const
    serve(local, installed(['sourcebooks']))
    const { unmount } = renderCard()
    await user.click(await screen.findByRole('button', { name: 'Uninstall' }))
    let dialog = await screen.findByRole('dialog', { name: 'Uninstall the Assistant’s model server?' })
    // It has no data of its own to ask about.
    expect(within(dialog).getAllByRole('checkbox')).toHaveLength(1)
    expect(within(dialog).getByRole('checkbox')).toBeDisabled()
    expect(within(dialog).getByText(/because other modules need them: Sourcebooks/)).toBeInTheDocument()
    unmount()

    serve(local, installed())
    POST.mockResolvedValue(ok({ reachable: true, state: 'uninstalling' }))
    renderCard()
    await user.click(await screen.findByRole('button', { name: 'Uninstall' }))
    dialog = await screen.findByRole('dialog')
    await user.click(within(dialog).getByRole('checkbox', { name: /downloaded models/ }))
    await user.click(within(dialog).getByRole('button', { name: 'Uninstall' }))
    expect(POST).toHaveBeenLastCalledWith(`${BASE}/uninstall`, {
      ...KEY,
      body: { deleteLibrary: false, deleteModels: true },
    })
  })
})
