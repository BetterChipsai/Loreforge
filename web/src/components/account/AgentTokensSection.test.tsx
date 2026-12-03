import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { AgentToken } from '@/api/agents'

import { connectionsOffered } from '@/lib/connectionsOffered'

import { AgentTokensSection } from './AgentTokensSection'

const { GET, POST, DELETE } = vi.hoisted(() => ({ GET: vi.fn(), POST: vi.fn(), DELETE: vi.fn() }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, POST, DELETE },
}))

const SECRET = `lf_${'a'.repeat(43)}`
const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const fail = (code: string) => ({
  error: { error: { code, message: code } },
  response: { ok: false, status: 409 } as Response,
})

const token = (over: Partial<AgentToken>): AgentToken => ({
  id: '0190c0de-0000-7000-8000-000000000001',
  name: 'Laptop',
  kind: 'token',
  scopes: ['read'],
  toolSet: 'full',
  createdAt: '2026-11-01T10:00:00Z',
  expiresAt: '2027-02-01T10:00:00Z',
  lastUsedAt: null,
  expired: false,
  ...over,
})

function renderSection(isDm = false) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <AgentTokensSection id="agents" title="AI agents" isDm={isDm} />
    </QueryClientProvider>,
  )
}

describe('AgentTokensSection', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('shows the secret once, with a copy button, and clears it on Done', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok({ enabled: true, tokens: [] }))
    POST.mockResolvedValue(ok({ token: token({}), secret: SECRET }))
    renderSection()
    expect(await screen.findByLabelText('Server address')).toHaveValue(`${window.location.origin}/mcp`)
    await user.type(screen.getByLabelText('Name'), 'Laptop')
    await user.click(screen.getByRole('button', { name: 'Create token' }))

    const field = await screen.findByLabelText('Token')
    expect(field).toHaveValue(SECRET)
    expect(screen.getByText('Token created. Copy it now: it is shown only once.')).toBeInTheDocument()
    expect(screen.getByLabelText<HTMLInputElement>('Command').value).toMatch(
      /^claude mcp add --transport http \S+ \S+\/mcp --header "Authorization: Bearer lf_/,
    )
    expect(screen.getAllByRole('button', { name: 'Copy' }).length).toBeGreaterThan(0)
    expect(POST).toHaveBeenCalledWith('/api/v1/account/agent-tokens', {
      body: { name: 'Laptop', expiresInDays: 90, toolSet: 'full', scopes: ['read'] },
    })

    await user.click(screen.getByRole('button', { name: 'Done' }))
    expect(screen.queryByDisplayValue(SECRET)).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Create token' })).toBeInTheDocument()
  })

  it('sends the chosen expiry and tool set', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok({ enabled: true, tokens: [] }))
    POST.mockResolvedValue(ok({ token: token({}), secret: SECRET }))
    renderSection()
    await user.type(await screen.findByLabelText('Name'), 'Pi')
    await user.selectOptions(screen.getByLabelText('Expires after'), '365')
    await user.click(screen.getByRole('radio', { name: 'Fewer tools for small local models' }))
    await user.click(screen.getByRole('button', { name: 'Create token' }))
    await waitFor(() =>
      expect(POST).toHaveBeenCalledWith('/api/v1/account/agent-tokens', {
        body: { name: 'Pi', expiresInDays: 365, toolSet: 'minimal', scopes: ['read'] },
      }),
    )
  })

  it('offers write and publish to DMs only, with read fixed on', async () => {
    GET.mockResolvedValue(ok({ enabled: true, tokens: [] }))
    const { unmount } = renderSection(false)
    expect(await screen.findByLabelText('Read what you can see')).toBeDisabled()
    expect(screen.queryByLabelText(/^Create and edit pages/)).not.toBeInTheDocument()
    expect(screen.queryByLabelText(/^Also show content to players/)).not.toBeInTheDocument()
    unmount()

    renderSection(true)
    expect(await screen.findByLabelText('Read what you can see')).toBeChecked()
    expect(screen.getByLabelText(/^Create and edit pages/)).toBeEnabled()
    expect(screen.getByLabelText(/^Also show content to players/)).toBeEnabled()
  })

  it('sends the write and publish scopes a DM ticks, and publish includes write', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok({ enabled: true, tokens: [] }))
    POST.mockResolvedValue(ok({ token: token({ scopes: ['read', 'write', 'publish'] }), secret: SECRET }))
    renderSection(true)
    await user.type(await screen.findByLabelText('Name'), 'Scribe')
    await user.click(screen.getByLabelText(/^Also show content to players/))
    expect(screen.getByLabelText(/^Create and edit pages/)).toBeDisabled()
    expect(screen.getByLabelText(/^Create and edit pages/)).toBeChecked()
    await user.click(screen.getByRole('button', { name: 'Create token' }))
    await waitFor(() =>
      expect(POST).toHaveBeenCalledWith('/api/v1/account/agent-tokens', {
        body: {
          name: 'Scribe',
          expiresInDays: 90,
          toolSet: 'full',
          scopes: ['read', 'publish'],
        },
      }),
    )
  })

  it('shows the message for a refused scope', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok({ enabled: true, tokens: [] }))
    POST.mockResolvedValue({
      error: { error: { code: 'invalid_token_scope', message: 'x', field: 'scopes' } },
      response: { ok: false, status: 422 } as Response,
    })
    renderSection(true)
    await user.type(await screen.findByLabelText('Name'), 'x')
    await user.click(screen.getByRole('button', { name: 'Create token' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('Only a DM can create a token that writes')
  })

  it('lists what each token may do', async () => {
    GET.mockResolvedValue(
      ok({
        enabled: true,
        tokens: [
          token({}),
          token({ id: '0190c0de-0000-7000-8000-000000000003', name: 'Scribe', scopes: ['read', 'write'] }),
        ],
      }),
    )
    renderSection(true)
    expect(await screen.findByText(/Reads and edits/)).toBeInTheDocument()
    expect(screen.getAllByText(/Reads(?! and)/).length).toBeGreaterThan(0)
  })

  it('lists tokens as never used or expired and revokes by id', async () => {
    const user = userEvent.setup()
    const fresh = token({})
    const old = token({ id: '0190c0de-0000-7000-8000-000000000002', name: 'Old', expired: true })
    GET.mockResolvedValue(ok({ enabled: true, tokens: [fresh, old] }))
    DELETE.mockResolvedValue(ok(undefined))
    renderSection()
    expect(await screen.findAllByText(/Never used/)).toHaveLength(2)
    expect(screen.getByText(/Expired/)).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Revoke the token Laptop' }))
    const dialog = await screen.findByRole('dialog')
    await user.click(within(dialog).getByRole('button', { name: 'Revoke' }))
    await waitFor(() =>
      expect(DELETE).toHaveBeenCalledWith('/api/v1/account/agent-tokens/{id}', {
        params: { path: { id: fresh.id } },
      }),
    )
  })

  it('hides the form while access is off', async () => {
    GET.mockResolvedValue(ok({ enabled: false, tokens: [token({})] }))
    renderSection()
    expect(await screen.findByText(/turned AI agent access off/)).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Create token' })).not.toBeInTheDocument()
    expect(screen.queryByLabelText('Name')).not.toBeInTheDocument()
  })

  it('shows a localized error when creating fails', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok({ enabled: true, tokens: [] }))
    POST.mockResolvedValue(fail('agent_token_limit'))
    renderSection()
    await user.type(await screen.findByLabelText('Name'), 'x')
    await user.click(screen.getByRole('button', { name: 'Create token' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('You already have 20 agent tokens')
  })

  it('lists connected apps apart from tokens, with the host, and revokes one', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(
      ok({
        enabled: true,
        tokens: [
          token({ name: 'Laptop' }),
          token({
            id: '0190c0de-0000-7000-8000-000000000002',
            name: '<img src=x onerror=alert(1)>',
            kind: 'oauth',
            redirectHost: 'claude.ai',
            scopes: ['read', 'write'],
          }),
        ],
      }),
    )
    DELETE.mockResolvedValue(ok({}))
    renderSection(true)
    expect(await screen.findByText('claude.ai')).toBeInTheDocument()
    expect(screen.getByText('Connected apps')).toBeInTheDocument()
    expect(screen.getByText('<img src=x onerror=alert(1)>')).toBeInTheDocument()
    expect(screen.getByText(/Access ends/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Revoke the token Laptop' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Revoke access for <img src=x onerror=alert(1)>' }))
    await user.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Revoke' }))
    await waitFor(() =>
      expect(DELETE).toHaveBeenCalledWith('/api/v1/account/agent-tokens/{id}', {
        params: { path: { id: '0190c0de-0000-7000-8000-000000000002' } },
      }),
    )
  })

  it('says nothing about connecting apps where the server offers none, until one exists', async () => {
    const where = { protocol: 'http:', hostname: 'wiki.example' }
    vi.stubGlobal('location', { ...window.location, ...where, origin: 'http://wiki.example' })
    try {
      GET.mockResolvedValue(ok({ enabled: true, tokens: [] }))
      renderSection(true)
      expect(await screen.findByText('Connected apps')).toBeInTheDocument()
      expect(screen.queryByText(/Apps such as Claude\.ai connect/)).not.toBeInTheDocument()
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('shows the connect hint on https, and a client without a host without a stray separator', async () => {
    expect(connectionsOffered({ protocol: 'https:', hostname: 'wiki.example' })).toBe(true)
    expect(connectionsOffered({ protocol: 'http:', hostname: '127.0.0.1' })).toBe(true)
    expect(connectionsOffered({ protocol: 'http:', hostname: 'wiki.example' })).toBe(false)
    GET.mockResolvedValue(
      ok({
        enabled: true,
        tokens: [
          token({
            id: '0190c0de-0000-7000-8000-000000000003',
            name: 'Hostless',
            kind: 'oauth',
            redirectHost: '',
            scopes: ['read'],
          }),
        ],
      }),
    )
    renderSection(true)
    expect(await screen.findByText('Hostless')).toBeInTheDocument()
    expect(screen.getByText(/Apps such as Claude\.ai connect/)).toBeInTheDocument()
    const line = screen.getByText(/Access ends/)
    expect(line.textContent?.startsWith(' · ')).toBe(false)
    expect(line.textContent?.startsWith('·')).toBe(false)
  })
})
