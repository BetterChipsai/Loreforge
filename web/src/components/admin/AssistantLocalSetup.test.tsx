import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { AssistantLocal } from '@/api/assistantModule'

import { AssistantLocalSetup } from './AssistantLocalSetup'
import { assistantModule, LOCAL_MODELS } from './assistantFixtures'

const { GET, PUT, POST, DELETE } = vi.hoisted(() => ({
  GET: vi.fn(),
  PUT: vi.fn(),
  POST: vi.fn(),
  DELETE: vi.fn(),
}))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, PUT, POST, DELETE },
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

const LOCAL = '/api/v1/admin/modules/assistant/local'
const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const fail = (status: number, code: string, field: string) => ({
  error: { error: { code, message: code, field } },
  response: { ok: false, status, statusText: code, headers: new Headers() } as Response,
})

function local(overrides: Partial<AssistantLocal> = {}): AssistantLocal {
  return assistantModule({ local: { source: 'manager', ...overrides } }).local
}

function renderSetup(value: AssistantLocal, onDirtyChange?: (dirty: boolean) => void) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <AssistantLocalSetup local={value} onDirtyChange={onDirtyChange} />
    </QueryClientProvider>,
  )
}

describe('choosing the local model and where it runs', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('offers every model with its size, and saves the one the DM picks', async () => {
    const user = userEvent.setup()
    const dirty = vi.fn()
    PUT.mockResolvedValue(ok(assistantModule({ local: { source: 'manager', modelId: 'qwen-4-35b' } })))
    renderSetup(local(), dirty)

    const select = screen.getByRole('combobox', { name: 'Model' })
    const options = screen.getAllByRole('option').map((option) => option.textContent)
    expect(options).toHaveLength(LOCAL_MODELS.length)
    expect(options[0]).toMatch(/^Inkling 2 Mini: .+ download, needs about 20 GB of memory \(recommended\)$/)
    expect(options[2]).toMatch(/^Qwen 4 35B-A3B: .+ download, needs about 40 GB of memory$/)
    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()

    await user.selectOptions(select, 'qwen-4-35b')
    expect(dirty).toHaveBeenLastCalledWith(true)
    await user.click(screen.getByRole('button', { name: 'Save' }))
    expect(PUT).toHaveBeenCalledWith(LOCAL, { body: { model: 'qwen-4-35b', remoteUrl: null } })
  })

  it('saves the address of a model server on another computer, and shows why one is refused', async () => {
    const user = userEvent.setup()
    PUT.mockResolvedValue(fail(422, 'assistant_server_invalid', 'remoteUrl'))
    renderSetup(local())

    expect(screen.queryByRole('textbox', { name: 'Address of that computer' })).not.toBeInTheDocument()
    await user.click(screen.getByRole('radio', { name: /another computer/i }))
    const address = screen.getByRole('textbox', { name: 'Address of that computer' })
    expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()

    await user.type(address, ' 192.168.1.50 ')
    await user.click(screen.getByRole('button', { name: 'Save' }))
    expect(PUT).toHaveBeenCalledWith(LOCAL, { body: { model: 'inkling-2-mini', remoteUrl: '192.168.1.50' } })
    expect(await screen.findByText(/That isn’t an address/)).toBeInTheDocument()
  })

  it('starts from the saved address, and going back to this server clears it', async () => {
    const user = userEvent.setup()
    PUT.mockResolvedValue(ok(assistantModule({ local: { source: 'manager' } })))
    renderSetup(local({ source: 'remote', remoteUrl: 'http://192.168.1.50:11434' }))

    expect(screen.getByRole('textbox', { name: 'Address of that computer' })).toHaveValue(
      'http://192.168.1.50:11434',
    )
    await user.click(screen.getByRole('radio', { name: /this server/i }))
    await user.click(screen.getByRole('button', { name: 'Save' }))
    expect(PUT).toHaveBeenCalledWith(LOCAL, { body: { model: 'inkling-2-mini', remoteUrl: null } })
  })

  it('names the model the host set, and offers no list or address then', () => {
    renderSetup(
      local({ source: 'env', modelSetByHost: true, model: 'my-model:7b', host: 'ollama.lan:11434' }),
    )
    expect(screen.getByText(/my-model:7b/)).toBeInTheDocument()
    expect(screen.queryByRole('combobox')).not.toBeInTheDocument()
    expect(screen.queryByRole('radio')).not.toBeInTheDocument()
  })

  it('warns when the saved model was removed, retired or needs a newer Ollama', async () => {
    const user = userEvent.setup()
    const retired = LOCAL_MODELS.map((option) =>
      option.id === 'gemma-4-12b' ? { ...option, retired: true, useInstead: 'inkling-2-mini' } : option,
    )
    const newer = retired.map((option) =>
      option.id === 'qwen-4-35b' ? { ...option, needsNewerOllama: true } : option,
    )
    renderSetup(local({ modelId: 'gemma-4-12b', models: newer, version: '0.40.18' }))

    expect(screen.getByText(/Gemma 4 12B is retired in this version/)).toBeInTheDocument()
    await user.selectOptions(screen.getByRole('combobox', { name: 'Model' }), 'qwen-4-35b')
    expect(screen.getByText(/Qwen 4 35B-A3B needs Ollama 0\.40\.22/)).toBeInTheDocument()
  })
})
