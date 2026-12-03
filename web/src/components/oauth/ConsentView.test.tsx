import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { ConsentReady } from '@/api/oauth'

import { ConsentView } from './ConsentView'

const { POST, goToClient } = vi.hoisted(() => ({ POST: vi.fn(), goToClient: vi.fn(() => true) }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { POST },
}))
vi.mock('@/lib/externalNavigation', async (original) => ({
  ...(await original<typeof import('@/lib/externalNavigation')>()),
  goToClient,
}))

const QUERY = 'client_id=abc&redirect_uri=http%3A%2F%2F127.0.0.1%3A5555%2Fcallback&state=xyz&scope=read+write'
const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const fail = (status: number, code: string) => ({
  error: { error: { code, message: code } },
  response: { ok: false, status } as Response,
})

const ready = (over: Partial<ConsentReady> = {}) => ({
  status: 'ready' as const,
  clientName: 'Claude',
  redirectUri: 'https://claude.ai/api/mcp/auth_callback',
  redirectHost: 'claude.ai',
  redirectIsLoopback: false,
  resource: 'https://wiki.example/mcp',
  signedInAs: { username: 'gm', displayName: 'Game Master', role: 'dm' as const },
  requestedScopes: ['read', 'publish'] as ConsentReady['requestedScopes'],
  allowedScopes: ['read', 'write', 'publish'] as ConsentReady['allowedScopes'],
  defaultScopes: ['read'] as ConsentReady['defaultScopes'],
  grantDays: 90,
  ...over,
})

const sentBody = () => (POST.mock.calls[1] as [string, { body: { scopes: string[] } }])[1].body

function renderView(query = QUERY) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <ConsentView query={query} />
    </QueryClientProvider>,
  )
}

describe('ConsentView', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('shows the app, where you go next and the notice, with only read ticked', async () => {
    POST.mockResolvedValueOnce(ok(ready()))
    renderView()
    await screen.findByRole('button', { name: 'Approve' })
    expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('Connect Claude to')
    expect(screen.getByText('claude.ai')).toBeInTheDocument()
    expect(screen.getByText('https://claude.ai/api/mcp/auth_callback')).toBeInTheDocument()
    expect(screen.getByText(/can't verify this app/)).toBeInTheDocument()
    expect(screen.getByText(/Signed in as Game Master \(DM\)/)).toBeInTheDocument()
    expect(POST).toHaveBeenCalledWith('/api/v1/oauth/consent/preview', { body: { query: QUERY } })
    const boxes = screen.getAllByRole('checkbox')
    expect(boxes).toHaveLength(3)
    expect(boxes[0]).toBeChecked()
    expect(boxes[0]).toBeDisabled()
    expect(boxes[1]).not.toBeChecked()
    // The app asked for publish; it is tagged but not ticked.
    expect(boxes[2]).not.toBeChecked()
    expect(screen.getAllByText('Requested by the app')).toHaveLength(2)
    expect(screen.getByRole('button', { name: 'Approve' })).not.toHaveFocus()
  })

  it('lets a DM tick write, and publish forces write on', async () => {
    const user = userEvent.setup()
    POST.mockResolvedValueOnce(ok(ready()))
    renderView()
    const boxes = await screen.findAllByRole('checkbox')
    const write = boxes[1]!
    const publish = boxes[2]!
    await user.click(publish)
    expect(write).toBeChecked()
    expect(write).toBeDisabled()
  })

  it('explains scopes for an app, not for a pasted token', async () => {
    POST.mockResolvedValueOnce(ok(ready()))
    renderView()
    await screen.findAllByRole('checkbox')
    expect(screen.getByText(/The app can do this as you/)).toBeInTheDocument()
    expect(screen.queryByText(/keep it secret/)).not.toBeInTheDocument()
  })

  it('tells a player the extra scopes the app asked for are not available', async () => {
    const player = { username: 'p', displayName: 'Mira', role: 'player' as const }
    POST.mockResolvedValueOnce(ok(ready({ allowedScopes: ['read'], signedInAs: player })))
    const { unmount } = renderView()
    expect(await screen.findByText(/Players can only grant reading/)).toBeInTheDocument()
    unmount()
    // An app that only asked to read has nothing to be told about, and a DM sees the boxes instead.
    POST.mockResolvedValueOnce(
      ok(ready({ allowedScopes: ['read'], requestedScopes: ['read'], signedInAs: player })),
    )
    renderView()
    await screen.findAllByRole('checkbox')
    expect(screen.queryByText(/Players can only grant reading/)).not.toBeInTheDocument()
  })

  it('shows a DM no player notice', async () => {
    POST.mockResolvedValueOnce(ok(ready()))
    renderView()
    await screen.findAllByRole('checkbox')
    expect(screen.queryByText(/Players can only grant reading/)).not.toBeInTheDocument()
  })

  it('shows a player only read', async () => {
    POST.mockResolvedValueOnce(
      ok(
        ready({
          allowedScopes: ['read'],
          signedInAs: { username: 'p', displayName: 'Mira', role: 'player' },
        }),
      ),
    )
    renderView()
    expect(await screen.findAllByRole('checkbox')).toHaveLength(1)
  })

  it('approves once with the chosen scopes and goes where the server says', async () => {
    const user = userEvent.setup()
    const url = 'https://claude.ai/api/mcp/auth_callback?code=lfc_x&state=xyz&iss=https%3A%2F%2Fwiki.example'
    POST.mockResolvedValueOnce(ok(ready()))
    POST.mockResolvedValueOnce(ok({ redirectUrl: url }))
    renderView()
    const write = (await screen.findAllByRole('checkbox'))[1]!
    await user.click(write)
    const approve = screen.getByRole('button', { name: 'Approve' })
    await user.dblClick(approve)
    await waitFor(() => expect(goToClient).toHaveBeenCalledWith(url))
    expect(POST).toHaveBeenCalledTimes(2)
    expect(POST).toHaveBeenLastCalledWith('/api/v1/oauth/consent/decision', {
      body: { query: QUERY, decision: 'approve', scopes: ['read', 'write'] },
    })
    expect(approve).toBeDisabled()
    expect(screen.getByRole('button', { name: 'Deny' })).toBeDisabled()
    expect(screen.getByText(/Returning to claude\.ai/)).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Continue to the app' })).toHaveAttribute('href', url)
  })

  it('sends write with publish, and only read for a player', async () => {
    const user = userEvent.setup()
    POST.mockResolvedValueOnce(ok(ready()))
    POST.mockResolvedValueOnce(ok({ redirectUrl: 'https://claude.ai/cb' }))
    renderView()
    const publish = (await screen.findAllByRole('checkbox'))[2]!
    await user.click(publish)
    await user.click(screen.getByRole('button', { name: 'Approve' }))
    await waitFor(() => expect(POST).toHaveBeenCalledTimes(2))
    expect(sentBody().scopes).toEqual(['read', 'write', 'publish'])
  })

  it('denies with no scopes beyond read', async () => {
    const user = userEvent.setup()
    POST.mockResolvedValueOnce(ok(ready()))
    POST.mockResolvedValueOnce(ok({ redirectUrl: 'https://claude.ai/cb?error=access_denied' }))
    renderView()
    await user.click(await screen.findByRole('button', { name: 'Deny' }))
    await waitFor(() => expect(goToClient).toHaveBeenCalledWith('https://claude.ai/cb?error=access_denied'))
    expect(sentBody()).toEqual({ query: QUERY, decision: 'deny', scopes: ['read'] })
  })

  it('shows a failed approval and lets the person try again', async () => {
    const user = userEvent.setup()
    POST.mockResolvedValueOnce(ok(ready()))
    POST.mockResolvedValueOnce(fail(409, 'oauth_grant_limit'))
    renderView()
    await user.click(await screen.findByRole('button', { name: 'Approve' }))
    expect(await screen.findByText(/already have 20 connected apps/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Approve' })).toBeEnabled()
    expect(goToClient).not.toHaveBeenCalled()
  })

  it('renders hostile client names as inert text', async () => {
    const name = '<img src=x onerror=alert(1)>‮evil'
    POST.mockResolvedValueOnce(ok(ready({ clientName: name, redirectHost: '<b>x</b>.example' })))
    const { container } = renderView()
    await screen.findByRole('button', { name: 'Approve' })
    expect(container.querySelector('img')).toBeNull()
    expect(container.querySelector('b')).toBeNull()
    expect(screen.getByRole('heading', { level: 1 }).querySelector('bdi')?.textContent).toBe(name)
  })

  it('notes a loopback app', async () => {
    POST.mockResolvedValueOnce(ok(ready({ redirectIsLoopback: true, redirectHost: '127.0.0.1:5555' })))
    renderView()
    expect(await screen.findByText('This app runs on your own computer.')).toBeInTheDocument()
  })

  it('shows a rejected request and goes back only on a press', async () => {
    const user = userEvent.setup()
    const redirectUrl = 'http://127.0.0.1:5555/callback?error=invalid_request&iss=x'
    POST.mockResolvedValueOnce(
      ok({
        status: 'rejected',
        error: 'invalid_request',
        clientName: 'Claude',
        redirectHost: '127.0.0.1:5555',
        redirectUrl,
      }),
    )
    renderView()
    expect(await screen.findByText("The app's request can't be approved")).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Approve' })).not.toBeInTheDocument()
    expect(goToClient).not.toHaveBeenCalled()
    await user.click(screen.getByRole('button', { name: 'Return to 127.0.0.1:5555' }))
    expect(goToClient).toHaveBeenCalledWith(redirectUrl)
  })

  it('shows an invalid request with no buttons and no link', async () => {
    POST.mockResolvedValueOnce(fail(400, 'oauth_request_invalid'))
    renderView()
    expect(await screen.findByText("This connection link isn't valid")).toBeInTheDocument()
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
    expect(screen.queryByRole('link', { name: /return|continue/i })).not.toBeInTheDocument()
  })

  it('says when apps cannot connect', async () => {
    POST.mockResolvedValueOnce(fail(409, 'agent_access_disabled'))
    renderView()
    expect(await screen.findByText(/AI agent access is switched off/)).toBeInTheDocument()
    expect(screen.queryByRole('button')).not.toBeInTheDocument()
  })
})
