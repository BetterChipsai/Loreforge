import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { AssistantCard } from './AssistantCard'
import { assistantModule, handSetLocal } from './assistantFixtures'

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
// A stub shows what the card hands the installer.
vi.mock('./AssistantInstaller', () => ({
  AssistantInstaller: ({ source, modelMissing }: { source: string; modelMissing?: boolean }) => (
    <div>
      Installer for source {source}
      {modelMissing ? ', model missing' : ''}
    </div>
  ),
}))

const MODULE = '/api/v1/admin/modules/assistant'
const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })

function renderCard() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <AssistantCard />
    </QueryClientProvider>,
  )
}

describe('the Assistant card on Admin → Modules', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('switches the Assistant off and shows the reply', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(
      ok(assistantModule({ enabled: true, available: true, provider: 'local', local: handSetLocal })),
    )
    PUT.mockImplementation(() => {
      const off = assistantModule({ enabled: false, provider: 'none', local: handSetLocal })
      GET.mockResolvedValue(ok(off))
      return Promise.resolve(ok(off))
    })
    renderCard()
    const toggle = await screen.findByRole('switch', { name: 'Use the Assistant' })
    await waitFor(() => expect(toggle).toBeEnabled())
    expect(toggle).toHaveAttribute('aria-checked', 'true')
    expect(screen.getByText('A model on your server.')).toBeInTheDocument()

    await user.click(toggle)
    expect(PUT).toHaveBeenCalledWith(MODULE, { body: { enabled: false } })
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'false'))
    expect(screen.getByText('Nothing yet. The Assistant has no model.')).toBeInTheDocument()
  })

  it('without a model server says it is not set up, and can not be switched on', async () => {
    GET.mockResolvedValue(ok(assistantModule()))
    renderCard()
    expect(await screen.findByText('No model server is set up.')).toBeInTheDocument()
    expect(
      screen.getByText(/Install one below with one click, or pick another computer in your network/),
    ).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'Use the Assistant' })).toBeDisabled()
    expect(screen.queryByRole('button', { name: /Install/ })).not.toBeInTheDocument()
    // The module's installer (a stub here) is told there is no source.
    expect(screen.getByText('Installer for source none')).toBeInTheDocument()
  })

  it('can be switched on with a saved key and the cloud model on, whatever the last error', async () => {
    GET.mockResolvedValue(
      ok(assistantModule({ cloud: { enabled: true, keySet: true, state: 'keyRejected' } })),
    )
    renderCard()
    await screen.findByText('No model server is set up.')
    expect(screen.getByRole('switch', { name: 'Use the Assistant' })).toBeEnabled()
  })

  it('tells the installer where the model server comes from, and shows what the probe found', async () => {
    GET.mockResolvedValue(
      ok(
        assistantModule({
          enabled: true,
          available: true,
          provider: 'local',
          local: { ...handSetLocal, modelReady: false },
        }),
      ),
    )
    renderCard()
    expect(
      await screen.findByText('The host set OLLAMA_URL, so the Assistant uses ollama.lan:11434.'),
    ).toBeInTheDocument()
    expect(screen.getByText('Installer for source env, model missing')).toBeInTheDocument()
    expect(screen.getByText('The model server answers.')).toBeInTheDocument()
    expect(screen.getByText('Ollama version 0.40.22.')).toBeInTheDocument()
    expect(screen.getByText(/The model Inkling 2 Mini is not downloaded yet/)).toBeInTheDocument()
    expect(screen.getByText('ollama pull inkling-2-mini:26b-a5b')).toBeInTheDocument()
  })

  it('has a missing model of an installed server downloaded by installing again', async () => {
    GET.mockResolvedValue(
      ok(
        assistantModule({
          local: { ...handSetLocal, source: 'manager', host: 'ollama:11434', modelReady: false },
        }),
      ),
    )
    renderCard()
    expect(
      await screen.findByText(
        'The model Inkling 2 Mini isn’t downloaded yet. Choose “Install again” below to download it. Once it is there, Loreforge deletes the model it replaced. Sourcebooks uses the same model.',
      ),
    ).toBeInTheDocument()
    expect(screen.queryByText(/^ollama pull/)).not.toBeInTheDocument()
    expect(screen.getByText('Installer for source manager, model missing')).toBeInTheDocument()
  })

  it('warns about an old or silent model server', async () => {
    GET.mockResolvedValue(
      ok(
        assistantModule({
          local: {
            source: 'env',
            host: 'ollama.lan:11434',
            reachable: true,
            version: '0.5.4',
            toolsSupported: false,
          },
        }),
      ),
    )
    renderCard()
    expect(await screen.findByText(/Ollama 0.5.4 is too old for the Assistant/)).toBeInTheDocument()
  })

  it('says when the model server does not answer', async () => {
    GET.mockResolvedValue(
      ok(assistantModule({ local: { source: 'env', host: 'ollama.lan:11434', reachable: false } })),
    )
    renderCard()
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('The model server does not answer.')
    expect(alert).toHaveTextContent('restarts Loreforge')
  })

  it('has the cloud model off by default, with its warning on the page', async () => {
    GET.mockResolvedValue(ok(assistantModule({ local: handSetLocal })))
    renderCard()
    const cloud = await screen.findByRole('region', { name: 'Cloud model' })
    expect(within(cloud).getByRole('switch', { name: 'Use the Claude API' })).toHaveAttribute(
      'aria-checked',
      'false',
    )
    expect(within(cloud).getByRole('status')).toHaveTextContent(
      /sends text outside your network to Anthropic/,
    )
    expect(within(cloud).queryByText('Cloud: chats go to Anthropic')).not.toBeInTheDocument()
  })

  it('shows a refused change as the message of its error code', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(assistantModule({ local: { source: 'env', host: 'x:1', reachable: true } })))
    PUT.mockResolvedValue({
      error: { error: { code: 'assistant_not_set_up', message: 'x' } },
      response: { ok: false, status: 409, statusText: 'Conflict', headers: new Headers() } as Response,
    })
    renderCard()
    const toggle = await screen.findByRole('switch', { name: 'Use the Assistant' })
    await waitFor(() => expect(toggle).toBeEnabled())
    await user.click(toggle)
    expect(await screen.findByText(/The Assistant has no model yet/)).toBeInTheDocument()
  })
})
