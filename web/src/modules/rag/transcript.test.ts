import { beforeEach, describe, expect, it } from 'vitest'

import type { RagTurn } from './api/client'
import { answerTurn, rollClarify, suggestionTurn } from './testing'
import {
  capTranscript,
  clearTranscript,
  CONVERSATION_KEY,
  forgetRagTab,
  loadTranscript,
  MAX_CHARS,
  MAX_ENTRIES,
  OWNER_KEY,
  saveTranscript,
  type StoredEntry,
  transcriptKey,
} from './transcript'

const ID = '0190f6a8-1c2d-7e3f-8a4b-5c6d7e8f9a0b'

const question = (text: string): StoredEntry => ({ kind: 'question', text })
const turn = (value: RagTurn): StoredEntry => ({ kind: 'turn', turn: value })
/** An answer of `text`. */
const answer = (text: string): StoredEntry => turn({ mode: 'answer', kind: 'answer', text, sources: [] })

describe('the remembered transcript', () => {
  beforeEach(() => sessionStorage.clear())

  it('round-trips every kind of turn', () => {
    const entries = [
      question('How does it work?'),
      turn(answerTurn),
      question('Suggest one'),
      turn(suggestionTurn),
      question('which table?'),
      turn({ ...rollClarify, mode: 'roll' }),
      question('slow'),
      { kind: 'cancelled' } as const,
    ]
    saveTranscript(ID, entries)
    expect(loadTranscript(ID)).toEqual(entries)
    clearTranscript(ID)
    expect(sessionStorage.getItem(transcriptKey(ID))).toBeNull()
    expect(loadTranscript(ID)).toEqual([])
  })

  it('keeps the newest 50 questions with their answers', () => {
    const entries = Array.from({ length: 60 }, (_, n) => [question(`q${n}`), turn(answerTurn)]).flat()
    const kept = capTranscript(entries)
    expect(kept).toHaveLength(MAX_ENTRIES)
    expect(kept[0]).toEqual(question('q10'))
  })

  it('keeps about 1 MB, dropping the oldest, and starts at a question', () => {
    const long = 'x'.repeat(MAX_CHARS / 4)
    const entries = [question('first'), answer(long), question('second'), turn(answerTurn)]
    entries.push(question('third'), answer(long), question('fourth'))
    entries.push(answer(long), question('fifth'), answer(long))
    const kept = capTranscript(entries)
    expect(JSON.stringify(kept).length).toBeLessThanOrEqual(MAX_CHARS)
    expect(kept[0]?.kind).toBe('question')
    expect(kept.at(-1)).toEqual(entries.at(-1))
    expect(kept).not.toContainEqual(question('first'))
    // One answer larger than the whole budget isn't kept at all.
    expect(capTranscript([question('huge'), answer('x'.repeat(MAX_CHARS))])).toEqual([])
  })

  it('reads a question left without its answer as cancelled', () => {
    saveTranscript(ID, [question('asked'), turn(answerTurn), question('left')])
    expect(loadTranscript(ID)).toEqual([
      question('asked'),
      turn(answerTurn),
      question('left'),
      { kind: 'cancelled' },
    ])
  })

  it.each([
    ['not JSON', '{'],
    ['not a list', '{"kind":"question","text":"x"}'],
    ['an unknown kind', '[{"kind":"error","error":{}}]'],
    ['a question without text', '[{"kind":"question"}]'],
    ['a turn of an unknown mode', '[{"kind":"turn","turn":{"mode":"poem"}}]'],
    ['an answer without sources', '[{"kind":"turn","turn":{"mode":"answer","text":"t"}}]'],
    ['a roll without its lists', '[{"kind":"turn","turn":{"mode":"roll","outcome":"hit"}}]'],
    [
      'a suggestion with a broken roll',
      '[{"kind":"turn","turn":{"mode":"suggestion","reply":"r","suggestions":[],"roll":{"outcome":"hit"}}}]',
    ],
  ])('ignores a stored transcript that is %s', (_what, raw) => {
    sessionStorage.setItem(transcriptKey(ID), raw)
    expect(loadTranscript(ID)).toEqual([])
  })

  it('stores nothing for an empty conversation', () => {
    sessionStorage.setItem(transcriptKey(ID), JSON.stringify([question('old')]))
    saveTranscript(ID, [])
    expect(sessionStorage.getItem(transcriptKey(ID))).toBeNull()
  })

  it('is forgotten with everything else of the module on sign-out, and nothing more', () => {
    sessionStorage.setItem(CONVERSATION_KEY, ID)
    sessionStorage.setItem(OWNER_KEY, 'someone')
    saveTranscript(ID, [question('mine')])
    saveTranscript('0190f6a8-0000-7000-8000-000000000002', [question('older')])
    sessionStorage.setItem('loreforge.viewAs', 'kept')
    forgetRagTab()
    const left = Array.from({ length: sessionStorage.length }, (_, index) => sessionStorage.key(index))
    expect(left).toEqual(['loreforge.viewAs'])
  })
})
