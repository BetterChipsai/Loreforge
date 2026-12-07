import '@/i18n'

import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { StepLine } from './StepLine'

describe('StepLine for Sourcebooks', () => {
  it.each([
    ['lookup_rules', 'Looked something up in Sourcebooks'],
    ['get_rules_entity', 'Opened a Sourcebooks entry'],
    ['ask_sourcebooks', 'Asked Sourcebooks'],
  ])('shows a fixed line for %s', (tool, text) => {
    render(<StepLine step={{ tool }} />)
    expect(screen.getByText(text)).toBeInTheDocument()
  })
})
