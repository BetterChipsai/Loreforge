import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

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

describe('SuggestionsCard', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('switches the module on and says what goes to the model', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok({ enabled: false, modelAvailable: true }))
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
    GET.mockResolvedValue(ok({ enabled: false, modelAvailable: false }))
    renderCard()
    expect(await screen.findByText(/none is set up yet/)).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'Suggest checks and knowledge' })).toBeDisabled()
  })

  it('can still be switched off when the model went away', async () => {
    GET.mockResolvedValue(ok({ enabled: true, modelAvailable: false }))
    renderCard()
    const toggle = await screen.findByRole('switch', { name: 'Suggest checks and knowledge' })
    await waitFor(() => expect(toggle).toBeEnabled())
  })
})
