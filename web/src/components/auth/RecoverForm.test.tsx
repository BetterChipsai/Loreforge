import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { RecoverForm } from './RecoverForm'

const { POST } = vi.hoisted(() => ({ POST: vi.fn() }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { POST },
}))

const KEY = '7qx2m 0b4kd zz9tn 4hj1c pq8rs w3v6e'
const PASSWORD = 'a brand new passphrase'
const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const fail = (status: number, code: string, field?: string) => ({
  error: { error: { code, message: code, field } },
  response: { ok: false, status } as Response,
})

function renderForm(onRecovered = vi.fn()) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={client}>
      <RecoverForm onRecovered={onRecovered} />
    </QueryClientProvider>,
  )
  return onRecovered
}

async function fill(password = PASSWORD, confirm = PASSWORD) {
  const user = userEvent.setup()
  await user.type(screen.getByLabelText('Username'), 'gamemaster')
  await user.type(screen.getByLabelText('Recovery key'), KEY)
  await user.type(screen.getByLabelText('Password', { exact: true }), password)
  await user.type(screen.getByLabelText('Repeat the password'), confirm)
  await user.click(screen.getByRole('button', { name: 'Set new password' }))
}

describe('RecoverForm', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('sends the username, key and new password, and hands on the new key', async () => {
    const result = {
      account: {
        id: '0190c0de-0000-7000-8000-000000000001',
        username: 'gamemaster',
        displayName: 'GM',
        role: 'dm',
      },
      recoveryKey: 'NEW00-NEW00-NEW00-NEW00-NEW00-NEW00',
    }
    POST.mockResolvedValue(ok(result))
    const onRecovered = renderForm()
    await fill()
    expect(POST).toHaveBeenCalledWith('/api/v1/auth/recover', {
      body: { username: 'gamemaster', recoveryKey: KEY, password: PASSWORD },
    })
    await vi.waitFor(() => expect(onRecovered).toHaveBeenCalled())
    expect(onRecovered.mock.calls[0]?.[0]).toEqual(result)
  })

  it('says when the username and key do not match', async () => {
    POST.mockResolvedValue(fail(400, 'recovery_invalid'))
    const onRecovered = renderForm()
    await fill()
    expect(await screen.findByRole('alert')).toHaveTextContent(
      "That username and recovery key don't match. Check both and try again.",
    )
    expect(onRecovered).not.toHaveBeenCalled()
  })

  it('checks that the passwords match before sending', async () => {
    renderForm()
    await fill(PASSWORD, 'something else entirely')
    expect(await screen.findByText("The passwords don't match.")).toBeInTheDocument()
    expect(POST).not.toHaveBeenCalled()
  })

  it('shows a password the server refuses at the password field', async () => {
    POST.mockResolvedValue(fail(422, 'invalid_password', 'password'))
    renderForm()
    await fill()
    expect(await screen.findByText('Passwords are 10–256 characters.')).toBeInTheDocument()
    expect(screen.getByLabelText('Password', { exact: true })).toHaveAttribute('aria-invalid', 'true')
  })
})
