import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { recorderModule } from '@/components/recorder/fixtures'

import { assistantModule } from './assistantFixtures'
import { ModulesPage } from './ModulesPage'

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

const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const tokenRow = {
  id: '0190c0de-0000-7000-8000-000000000009',
  name: 'Desk',
  scopes: ['read'],
  toolSet: 'minimal',
  createdAt: '2026-11-01T10:00:00Z',
  expiresAt: '2027-02-01T10:00:00Z',
  lastUsedAt: null,
  expired: false,
  owner: { id: '0190c0de-0000-7000-8000-0000000000aa', username: 'mira', displayName: 'Mira' },
}

/** Each card reads its own path: the agents card, the Assistant's, and those a release lists. */
function serve(agents: unknown, listed: string[] = []) {
  GET.mockImplementation((path: string) => {
    if (path === '/api/v1/admin/modules/assistant') return Promise.resolve(ok(assistantModule()))
    if (path === '/api/v1/admin/modules/discord-recorder') return Promise.resolve(ok(recorderModule()))
    if (path === '/api/v1/admin/modules') return Promise.resolve(ok({ modules: listed }))
    if (path === '/api/v1/admin/modules/{key}/installer') {
      return Promise.resolve(ok({ reachable: true, state: 'notInstalled' }))
    }
    return Promise.resolve(ok(agents))
  })
}

function renderPage() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <ModulesPage />
    </QueryClientProvider>,
  )
}

describe('ModulesPage', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('has a labelled switch that sends the toggled value', async () => {
    const user = userEvent.setup()
    serve({ enabled: false, tokens: [] })
    PUT.mockResolvedValue(ok({ enabled: true, tokens: [] }))
    renderPage()
    expect(screen.getByRole('heading', { level: 1, name: 'Modules' })).toBeInTheDocument()
    const toggle = await screen.findByRole('switch', { name: /Allow AI agents/ })
    await waitFor(() => expect(toggle).toBeEnabled())
    expect(toggle).toHaveAttribute('aria-checked', 'false')
    expect(toggle).toHaveAccessibleDescription(/off by default/)
    await user.click(toggle)
    await waitFor(() =>
      expect(PUT).toHaveBeenCalledWith('/api/v1/admin/agent-access', { body: { enabled: true } }),
    )
  })

  it('has a plain card for each module that comes with the releases and has none of its own', async () => {
    serve({ enabled: false, tokens: [] }, ['assistant', 'sourcebooks', 'speech', 'maps'])
    renderPage()
    const card = await screen.findByRole('region', { name: 'speech' })
    expect(await within(card).findByRole('button', { name: 'Install' })).toBeInTheDocument()
    expect(await screen.findByRole('region', { name: 'maps' })).toBeInTheDocument()
    expect(screen.queryByRole('region', { name: 'assistant' })).not.toBeInTheDocument()
    expect(screen.queryByRole('region', { name: 'sourcebooks' })).not.toBeInTheDocument()
  })

  it('lists every token with its owner and revokes by id', async () => {
    const user = userEvent.setup()
    serve({ enabled: true, tokens: [tokenRow] })
    DELETE.mockResolvedValue(ok(undefined))
    renderPage()
    expect(await screen.findByText('Desk')).toBeInTheDocument()
    expect(screen.getByText(/Mira \(mira\)/)).toBeInTheDocument()
    expect(screen.getByText(/Never used/)).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'Allow AI agents' })).toHaveAttribute('aria-checked', 'true')

    await user.click(screen.getByRole('button', { name: 'Revoke the token Desk of Mira' }))
    const dialog = await screen.findByRole('dialog')
    await user.click(within(dialog).getByRole('button', { name: 'Revoke' }))
    await waitFor(() =>
      expect(DELETE).toHaveBeenCalledWith('/api/v1/admin/agent-tokens/{id}', {
        params: { path: { id: tokenRow.id } },
      }),
    )
  })

  it('shows the Assistant between the agents and Sourcebooks', async () => {
    serve({ enabled: false, tokens: [] })
    renderPage()
    await screen.findByRole('switch', { name: 'Use the Assistant' })
    const cards = screen.getAllByRole('region').map((card) => card.getAttribute('aria-labelledby'))
    const headings = cards.map((id) => (id ? document.getElementById(id)?.textContent : null))
    expect(headings.slice(0, 2)).toEqual(['AI agent access', 'Assistant'])
  })
})
