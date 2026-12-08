import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { RecoveryKeySection } from './RecoveryKeySection'

const { GET, POST } = vi.hoisted(() => ({ GET: vi.fn(), POST: vi.fn() }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, POST },
}))

const KEY = '7QX2M-0B4KD-ZZ9TN-4HJ1C-PQ8RS-W3V6E'
const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const fail = (status: number, code: string, field?: string) => ({
  error: { error: { code, message: code, field } },
  response: { ok: false, status } as Response,
})

function renderSection() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <RecoveryKeySection id="recovery-key" title="Recovery key" />
    </QueryClientProvider>,
  )
}

describe('RecoveryKeySection', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('asks a DM without a key to create one, and shows it once', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok({ createdAt: null }))
    POST.mockResolvedValue(ok({ recoveryKey: KEY, createdAt: '2026-12-07T22:00:00Z' }))
    renderSection()

    expect(
      await screen.findByText(
        "You don't have a recovery key yet. Create one so you can reset your password yourself.",
      ),
    ).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Create recovery key' }))
    await user.type(screen.getByLabelText('Current password'), 'correct horse battery staple')
    await user.click(screen.getByRole('button', { name: 'Create recovery key' }))

    expect(POST).toHaveBeenCalledWith('/api/v1/account/recovery-key', {
      body: { currentPassword: 'correct horse battery staple' },
    })
    expect(await screen.findByRole('textbox', { name: 'Recovery key' })).toHaveValue(KEY)
    expect(screen.getByText('Your recovery key is ready.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Done' })).toBeDisabled()
    await user.click(screen.getByRole('checkbox', { name: 'I saved my recovery key' }))
    await user.click(screen.getByRole('button', { name: 'Done' }))

    expect(screen.queryByDisplayValue(KEY)).not.toBeInTheDocument()
    expect(screen.getByText(/Your recovery key was created on/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Create a new recovery key' })).toBeInTheDocument()
  })

  it('says that a new key replaced the old one', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok({ createdAt: '2026-12-01T10:00:00Z' }))
    POST.mockResolvedValue(ok({ recoveryKey: KEY, createdAt: '2026-12-07T22:00:00Z' }))
    renderSection()

    await user.click(await screen.findByRole('button', { name: 'Create a new recovery key' }))
    await user.type(screen.getByLabelText('Current password'), 'correct horse battery staple')
    await user.click(screen.getByRole('button', { name: 'Create recovery key' }))
    expect(await screen.findByText('Your new recovery key. The old one no longer works.')).toBeInTheDocument()
  })

  it('shows a wrong password at the field and keeps the old key', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok({ createdAt: '2026-12-01T10:00:00Z' }))
    POST.mockResolvedValue(fail(422, 'wrong_password', 'currentPassword'))
    renderSection()

    expect(await screen.findByText(/Your recovery key was created on/)).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Create a new recovery key' }))
    await user.type(screen.getByLabelText('Current password'), 'not my password')
    await user.click(screen.getByRole('button', { name: 'Create recovery key' }))

    expect(await screen.findByText('Your current password is not correct.')).toBeInTheDocument()
    expect(screen.getByLabelText('Current password')).toHaveAttribute('aria-invalid', 'true')
    expect(screen.queryByRole('checkbox')).not.toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(screen.queryByLabelText('Current password')).not.toBeInTheDocument()
  })
})
