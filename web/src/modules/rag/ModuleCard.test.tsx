import '@/i18n'
import './i18n'

import { screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { RagNavLink } from './index'
import RagModuleCard from './ModuleCard'
import { ok, renderWithClient } from './testing'

const { GET, PUT } = vi.hoisted(() => ({ GET: vi.fn(), PUT: vi.fn() }))
vi.mock('./api/fetch', () => ({ ragFetch: { GET, PUT, POST: vi.fn(), DELETE: vi.fn() } }))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))
vi.mock('@tanstack/react-router', () => ({
  Link: ({ to, children }: { to: string; children: ReactNode }) => <a href={to}>{children}</a>,
}))

const MODULE = '/api/v1/admin/modules/sourcebooks'

describe('the Sourcebooks card on Admin → Modules', () => {
  beforeEach(() => {
    GET.mockReset()
    PUT.mockReset()
  })

  it('switches the module off and shows the answer', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok({ enabled: true, configured: true }))
    PUT.mockResolvedValue(ok({ enabled: false, configured: true }))
    renderWithClient(<RagModuleCard />)
    const toggle = await screen.findByRole('switch', { name: 'Use Sourcebooks' })
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'true'))
    expect(toggle).toBeEnabled()

    await user.click(toggle)
    expect(PUT).toHaveBeenCalledWith(MODULE, { body: { enabled: false } })
    await waitFor(() => expect(toggle).toHaveAttribute('aria-checked', 'false'))
    expect(screen.getByText('Off')).toBeInTheDocument()
  })

  it('can’t be switched on before the service is set up', async () => {
    GET.mockResolvedValue(ok({ enabled: false, configured: false }))
    renderWithClient(<RagModuleCard />)
    expect(
      await screen.findByText(/isn’t set up on this server, so the module can’t be switched on/),
    ).toBeInTheDocument()
    expect(screen.getByRole('switch', { name: 'Use Sourcebooks' })).toBeDisabled()
  })

  it('can still be switched off when the service is gone', async () => {
    GET.mockResolvedValue(ok({ enabled: true, configured: false }))
    renderWithClient(<RagModuleCard />)
    const toggle = await screen.findByRole('switch', { name: 'Use Sourcebooks' })
    await waitFor(() => expect(toggle).toBeEnabled())
  })
})

describe('the sidebar link', () => {
  beforeEach(() => GET.mockReset())

  it('is there while the module is on', async () => {
    GET.mockResolvedValue(ok({ enabled: true, configured: true }))
    renderWithClient(<RagNavLink />)
    expect(await screen.findByRole('link', { name: 'Sourcebooks' })).toHaveAttribute('href', '/sourcebooks')
  })

  it('is gone while it is off', async () => {
    GET.mockResolvedValue(ok({ enabled: false, configured: true }))
    renderWithClient(<RagNavLink />)
    await waitFor(() => expect(GET).toHaveBeenCalledWith(MODULE))
    expect(screen.queryByRole('link')).not.toBeInTheDocument()
  })
})
