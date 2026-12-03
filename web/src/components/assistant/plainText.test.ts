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

  it('leaves out a mention that is still being written while an answer streams', () => {
    expect(plainText('See [[Mira Voss|page:0190a3b4-00', true)).toBe('See ')
    expect(plainText('See [[Mira', true)).toBe('See ')
    expect(plainText('See [[Mira|page:1]] and [[Tob', true)).toBe('See Mira and ')
    // A stored answer is shown as it is.
    expect(plainText('See [[Mira|page:0190', false)).toBe('See [[Mira|page:0190')
  })
})
