import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { assistantModule } from '@/components/admin/assistantFixtures'

import { SuggestionsCard } from './SuggestionsCard'

const { GET, PUT } = vi.hoisted(() => ({ GET: vi.fn(), PUT: vi.fn() }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, PUT },
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })

function renderCard() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <SuggestionsCard />
    </QueryClientProvider>,
  )
}

/** The module view and the Assistant's view, by path. */
function serve(
  suggestions: { enabled: boolean; modelAvailable: boolean },
  cloud: Partial<ReturnType<typeof assistantModule>['cloud']> = {},
) {
  GET.mockImplementation((path: string) =>
    Promise.resolve(
      ok(path === '/api/v1/admin/modules/assistant' ? assistantModule({ cloud }) : suggestions),
    ),
  )
}

describe('SuggestionsCard', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('shows the cloud badge only while the cloud model is on, allowed and has a key', async () => {
    serve({ enabled: true, modelAvailable: true }, { enabled: true, keySet: true })
    const first = renderCard()
    expect(await screen.findByText('Cloud: suggestions go to Anthropic')).toBeInTheDocument()
    first.unmount()

    for (const cloud of [
      { enabled: false, keySet: true },
      { enabled: true, keySet: false },
      { enabled: true, keySet: true, allowed: false },
    ]) {
      serve({ enabled: true, modelAvailable: true }, cloud)
      const view = renderCard()
      await screen.findByRole('switch', { name: 'Suggest checks and knowledge' })
      await waitFor(() => expect(GET).toHaveBeenCalledWith('/api/v1/admin/modules/assistant'))
      expect(screen.queryByText('Cloud: suggestions go to Anthropic')).not.toBeInTheDocument()
      view.unmount()
      GET.mockReset()
    }
  })

  it('names the Assistant’s model and the cloud model in its hint and its missing-model note', async () => {
    serve({ enabled: false, modelAvailable: false })
    renderCard()
    expect(await screen.findByText(/Set up the Assistant’s model under Modules\./)).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'Suggest checks and knowledge' })).toHaveAccessibleDescription(
      /Assistant’s language model \(or the cloud model, if you switched it on\)/,
    )
  })

  it('switches the module on and says what goes to the model', async () => {
    const user = userEvent.setup()
    serve({ enabled: false, modelAvailable: true })
    PUT.mockResolvedValue(ok({ enabled: true, modelAvailable: true }))
    renderCard()
    expect(screen.getByRole('heading', { name: 'DM suggestions' })).toBeInTheDocument()
    const toggle = await screen.findByRole('switch', { name: 'Suggest checks and knowledge' })
    await waitFor(() => expect(toggle).toBeEnabled())
    expect(toggle).toHaveAttribute('aria-checked', 'false')
    expect(toggle).toHaveAccessibleDescription(/language model/)
    await user.click(toggle)
    await waitFor(() =>
      expect(PUT).toHaveBeenCalledWith('/api/v1/admin/modules/dm-suggestions', { body: { enabled: true } }),
    )
  })

  it('cannot be switched on without a model, and says why', async () => {
    serve({ enabled: false, modelAvailable: false })
    renderCard()
    expect(await screen.findByText(/none is set up yet/)).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'Suggest checks and knowledge' })).toBeDisabled()
  })

  it('can still be switched off when the model went away', async () => {
    serve({ enabled: true, modelAvailable: false })
    renderCard()
    const toggle = await screen.findByRole('switch', { name: 'Suggest checks and knowledge' })
    await waitFor(() => expect(toggle).toBeEnabled())
  })
})
