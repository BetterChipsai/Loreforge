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

  it('reads a mention written in a table cell, with an escaped separator', () => {
    expect(plainText('[[The Old Tower\\|page:1]]')).toBe('The Old Tower')
  })

  it('shows a made-up web address for a page as the label alone', () => {
    const id = '01a252a7-1411-76ba-8532-d0477c66f2a7'
    expect(plainText(`See [The Pale King](https://example.com/page/${id}).`)).toBe('See The Pale King.')
    expect(plainText(`[The Vale](map:${id}) and [Mira](/p/${id}/mira)`)).toBe('The Vale and Mira')
  })

  it('shows another web link as its label and address, never as markup', () => {
    expect(plainText('See [the rules](https://rules.example.org/grapple).')).toBe(
      'See the rules (https://rules.example.org/grapple).',
    )
    expect(plainText('[x](javascript:alert)')).toBe('[x](javascript:alert)')
  })

  it('leaves out a Markdown link that is still being written', () => {
    expect(plainText('See [The Pale King](https://example.com/pa', true)).toBe('See ')
    expect(plainText('Roll [1d20] now', true)).toBe('Roll [1d20] now')
  })
})
