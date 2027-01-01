import type { Recording, Transcript } from '@/api/transcripts'

/** A position in a recording as a clock shows it: 1:02:03. */
export function clock(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000))
  const two = (value: number) => String(value).padStart(2, '0')
  return `${Math.floor(seconds / 3600)}:${two(Math.floor(seconds / 60) % 60)}:${two(seconds % 60)}`
}

/** Who a file is probably of: "1-mira_s.ogg" is "mira s". The DM sees it and can change it. */
export function speakerOf(fileName: string): string {
  return fileName
    .replace(/\.[^.]*$/, '')
    .replace(/^\d+[-_. ]+/, '')
    .replace(/[_\s]+/g, ' ')
    .trim()
}

export function speakers(recordings: readonly Recording[]): Map<string, string> {
  return new Map(recordings.map((recording) => [recording.id, recording.speaker]))
}

/** The whole transcript as plain text, one line for each line, to read or keep elsewhere. */
export function asText(transcript: Transcript): string {
  const names = speakers(transcript.recordings)
  const lines = transcript.lines.map(
    (line) => `[${clock(line.startMs)}] ${names.get(line.recordingId) ?? ''}: ${line.text}`,
  )
  return [transcript.title, '', ...lines, ''].join('\n')
}

/** A file name from a title, without what file systems refuse. */
export function textFileName(title: string): string {
  const name = title
    .replace(/[\\/:*?"<>|]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  return `${name || 'transcript'}.txt`
}

/** Moves the focus to a field that took the place of the button that opened it. */
export function focusOnOpen(element: HTMLElement | null): void {
  element?.focus()
}
