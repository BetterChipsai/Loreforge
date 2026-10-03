import { describe, expect, it } from 'vitest'

import { MARK_END as E, MARK_START as S, parseSnippet } from './snippet'

describe('parseSnippet', () => {
  it('splits plain text and highlighted words', () => {
    expect(parseSnippet(`the ${S}red${E} ${S}dragon${E} sleeps`)).toEqual([
      { text: 'the ', marked: false },
      { text: 'red', marked: true },
      { text: ' ', marked: false },
      { text: 'dragon', marked: true },
      { text: ' sleeps', marked: false },
    ])
  })

  it('returns plain text unchanged and nothing for an empty snippet', () => {
    expect(parseSnippet('no markers here')).toEqual([{ text: 'no markers here', marked: false }])
    expect(parseSnippet('')).toEqual([])
  })

  it('joins adjacent highlights and drops empty ones', () => {
    expect(parseSnippet(`${S}fire${E}${S}brand${E}${S}${E}!`)).toEqual([
      { text: 'firebrand', marked: true },
      { text: '!', marked: false },
    ])
  })

  it('ignores an end without a start and highlights an open start to the end', () => {
    expect(parseSnippet(`stray${E} end`)).toEqual([{ text: 'stray end', marked: false }])
    expect(parseSnippet(`cut ${S}off`)).toEqual([
      { text: 'cut ', marked: false },
      { text: 'off', marked: true },
    ])
  })

  it('keeps markup-looking text as text', () => {
    expect(parseSnippet(`<b>${S}bold${E}</b>`)).toEqual([
      { text: '<b>', marked: false },
      { text: 'bold', marked: true },
      { text: '</b>', marked: false },
    ])
  })
})
