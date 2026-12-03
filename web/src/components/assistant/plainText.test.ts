import { describe, expect, it } from 'vitest'

import { plainText } from './plainText'

describe('plainText', () => {
  it('shows a mention as its label, without id or link', () => {
    expect(plainText('Ask [[Mira Voss|page:0190a3b4-0000-7000-8000-000000000001]] about it.')).toBe(
      'Ask Mira Voss about it.',
    )
  })

  it('handles several mentions and leaves other brackets alone', () => {
    expect(plainText('[[A|page:1]] and [[B|map:2]] [not a mention] [[broken')).toBe(
      'A and B [not a mention] [[broken',
    )
  })

  it('keeps ordinary text as it is', () => {
    expect(plainText('<b>Not bold</b>\nline two')).toBe('<b>Not bold</b>\nline two')
  })
})
