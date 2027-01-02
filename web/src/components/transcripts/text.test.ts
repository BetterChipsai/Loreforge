import { describe, expect, it } from 'vitest'

import type { Transcript } from '@/api/transcripts'

import { asText, clock, speakerOf, textFileName } from './text'

describe('the words of a transcript', () => {
  it('shows a position as a clock does', () => {
    expect([0, 999, 61_000, 3_723_900, 36_000_000, -5].map(clock)).toEqual([
      '0:00:00',
      '0:00:00',
      '0:01:01',
      '1:02:03',
      '10:00:00',
      '0:00:00',
    ])
  })

  it('guesses who a file is of', () => {
    expect(
      ['1-mira_s.ogg', '12. Tobin.flac', 'Sela', 'gm.final.mp3', '2024.wav', '3-.ogg', '.ogg'].map(speakerOf),
    ).toEqual(['mira s', 'Tobin', 'Sela', 'gm.final', '2024', '', ''])
  })

  it('writes the whole transcript as text, each line with who said it', () => {
    const transcript = {
      title: 'Session 4',
      recordings: [
        { id: 'a', speaker: 'Mira' },
        { id: 'b', speaker: 'Tobin' },
      ],
      lines: [
        { recordingId: 'b', seq: 0, startMs: 1000, endMs: 2000, text: 'Hallo.', edited: false },
        { recordingId: 'a', seq: 0, startMs: 61_000, endMs: 62_000, text: 'Leise!', edited: true },
      ],
    } as unknown as Transcript
    expect(asText(transcript)).toBe('Session 4\n\n[0:00:01] Tobin: Hallo.\n[0:01:01] Mira: Leise!\n')
  })

  it('makes a file name of any title', () => {
    expect(textFileName('Session 4: the "end"?')).toBe('Session 4 the end.txt')
    expect(textFileName('///')).toBe('transcript.txt')
  })
})
