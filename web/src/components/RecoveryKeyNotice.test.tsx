import '@/i18n'

import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import { RecoveryKeyNotice } from './RecoveryKeyNotice'

const KEY = '7QX2M-0B4KD-ZZ9TN-4HJ1C-PQ8RS-W3V6E'

describe('RecoveryKeyNotice', () => {
  it('shows the key and continues only once the DM says it is saved', async () => {
    const user = userEvent.setup()
    const onContinue = vi.fn()
    render(<RecoveryKeyNotice recoveryKey={KEY} continueLabel="Continue" onContinue={onContinue} />)

    expect(screen.getByLabelText('Recovery key')).toHaveValue(KEY)
    expect(screen.getByRole('button', { name: 'Copy' })).toBeInTheDocument()
    const proceed = screen.getByRole('button', { name: 'Continue' })
    expect(proceed).toBeDisabled()

    await user.click(screen.getByRole('checkbox', { name: 'I saved my recovery key' }))
    expect(proceed).toBeEnabled()
    await user.click(proceed)
    expect(onContinue).toHaveBeenCalledOnce()
  })
})
