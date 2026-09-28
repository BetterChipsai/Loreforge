import '@/i18n'

import { render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { PageView } from '@/api/content'

import { SessionSubtitle } from './Subtitle'

const page: PageView = {
  id: 'p',
  universe: { id: 'u', name: 'U' },
  kind: 'sessionLog',
  title: 'T',
  slug: 't',
}
const day = (display: string) => ({ value: { sortKey: 0, display } })

describe('SessionSubtitle', () => {
  it('shows the number and the in-world dates the viewer may see', () => {
    render(
      <SessionSubtitle
        page={page}
        sheet={{ session: { number: { value: 3 }, inWorldStart: day('1st'), inWorldEnd: day('3rd') } }}
      />,
    )
    expect(screen.getByText('Session 3 · 1st to 3rd')).toBeInTheDocument()
  })

  it('shows one date once, and nothing without number or dates', () => {
    const { container, rerender } = render(
      <SessionSubtitle
        page={page}
        sheet={{ session: { inWorldStart: day('1st'), inWorldEnd: day('1st') } }}
      />,
    )
    expect(container).toHaveTextContent(/^1st$/)
    rerender(<SessionSubtitle page={page} sheet={{}} />)
    expect(container).toBeEmptyDOMElement()
  })
})
