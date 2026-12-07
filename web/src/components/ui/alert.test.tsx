import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { Alert } from './alert'

describe('Alert', () => {
  it('announces errors', () => {
    render(<Alert tone="error">Broken</Alert>)
    expect(screen.getByRole('alert')).toHaveTextContent('Broken')
  })

  it('has a warning tone with its own icon, as a polite status', () => {
    const { container } = render(<Alert tone="warning">Data leaves the network</Alert>)
    const status = screen.getByRole('status')
    expect(status).toHaveTextContent('Data leaves the network')
    // The icon is decoration: the words carry the meaning, so it is hidden from readers.
    const icon = container.querySelector('svg')
    expect(icon).not.toBeNull()
    expect(icon).toHaveAttribute('aria-hidden', 'true')
    expect(icon?.getAttribute('class')).toContain('lucide-triangle-alert')
  })
})
