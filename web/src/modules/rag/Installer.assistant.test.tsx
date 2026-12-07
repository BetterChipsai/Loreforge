import '@/i18n'
import './i18n'

import { screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { assistantModule, handSetLocal } from '@/components/admin/assistantFixtures'

import RagModuleCard from './ModuleCard'
import { ok, renderWithClient } from './testing'

const { GET, ASSISTANT } = vi.hoisted(() => ({ GET: vi.fn(), ASSISTANT: vi.fn() }))
vi.mock('./api/fetch', () => ({ ragFetch: { GET, PUT: vi.fn(), POST: vi.fn(), DELETE: vi.fn() } }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET: ASSISTANT },
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

const sourcebooks = (usedBy: string[]) => ({
  enabled: true,
  configured: false,
  installer: {
    reachable: true,
    state: 'installed',
    library: { present: true, hostFolder: false },
    models: { present: true, hostFolder: false },
    components: [
      { key: 'ollama', present: true, running: true, outdated: false, gpu: true, onGateway: true, usedBy },
    ],
  },
})

async function openUninstall() {
  const user = userEvent.setup()
  renderWithClient(<RagModuleCard />)
  await user.click(await screen.findByRole('button', { name: 'Uninstall' }))
  return screen.findByRole('dialog', { name: 'Uninstall Sourcebooks?' })
}

describe('uninstalling Sourcebooks while the Assistant uses the same model server', () => {
  beforeEach(() => {
    GET.mockReset()
    ASSISTANT.mockReset()
    ASSISTANT.mockResolvedValue(ok(assistantModule()))
  })

  it('says the Assistant keeps the server and its model', async () => {
    GET.mockResolvedValue(ok(sourcebooks(['assistant'])))
    const dialog = await openUninstall()
    expect(within(dialog).getByText(/The Assistant uses the same model server/)).toBeInTheDocument()
    expect(within(dialog).getByRole('checkbox', { name: /Also delete the downloaded models/ })).toBeEnabled()
  })

  it('has nothing to add when nothing else uses the model server', async () => {
    GET.mockResolvedValue(ok(sourcebooks([])))
    const dialog = await openUninstall()
    expect(within(dialog).queryByText(/The Assistant uses the same model server/)).not.toBeInTheDocument()
  })

  it('refuses to delete the models when the host pointed OLLAMA_URL at the managed model server', async () => {
    GET.mockResolvedValue(ok(sourcebooks([])))
    ASSISTANT.mockResolvedValue(
      ok(assistantModule({ enabled: true, local: { ...handSetLocal, host: 'ollama:11434' } })),
    )
    const dialog = await openUninstall()
    expect(
      await within(dialog).findByText(/reaches this model server through OLLAMA_URL/),
    ).toBeInTheDocument()
    expect(within(dialog).getByRole('checkbox', { name: /Also delete the downloaded models/ })).toBeDisabled()
  })

  it('does not mind an OLLAMA_URL that points somewhere else', async () => {
    GET.mockResolvedValue(ok(sourcebooks([])))
    ASSISTANT.mockResolvedValue(ok(assistantModule({ enabled: true, local: handSetLocal })))
    const dialog = await openUninstall()
    expect(within(dialog).queryByText(/through OLLAMA_URL/)).not.toBeInTheDocument()
    expect(within(dialog).getByRole('checkbox', { name: /Also delete the downloaded models/ })).toBeEnabled()
  })
})
