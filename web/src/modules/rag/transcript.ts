import type { RagTurn } from './api/client'

/**
 * What this browser tab remembers of Sourcebooks, in `sessionStorage`: the conversation it is in,
 * whose it is, and each conversation's visible transcript, so a reload or leaving the page and
 * coming back shows the chat again. Signing out forgets all of it (`forgetRagTab`, called by the
 * app's `endSession`), so the next account on this tab never sees it.
 *
 * This file imports nothing from the app at runtime, so the session code can call it.
 */
export const CONVERSATION_KEY = 'loreforge.rag.conversation'
/** The id of the account whose conversation this tab is in. */
export const OWNER_KEY = 'loreforge.rag.owner'
const TRANSCRIPT_PREFIX = 'loreforge.rag.transcript.'
const PREFIX = 'loreforge.rag.'

/** The most entries kept per conversation: 50 questions with their answers. */
export const MAX_ENTRIES = 100
/** The longest stored transcript, in characters of JSON (about 1 MB). */
export const MAX_CHARS = 1_000_000

/** An entry of a transcript as stored. Errors aren't kept: they only matter when they happen. */
export type StoredEntry =
  { kind: 'question'; text: string } | { kind: 'turn'; turn: RagTurn } | { kind: 'cancelled' }

export function transcriptKey(conversation: string): string {
  return `${TRANSCRIPT_PREFIX}${conversation}`
}

/** A value this tab remembers, or `null`. */
export function readStored(key: string): string | null {
  try {
    return sessionStorage.getItem(key)
  } catch {
    // Storage may be unavailable (private mode): nothing is remembered then.
    return null
  }
}

/** Remembers a value in this tab (`null` forgets it). */
export function writeStored(key: string, value: string | null): void {
  try {
    if (value === null) sessionStorage.removeItem(key)
    else sessionStorage.setItem(key, value)
  } catch {
    // Full or unavailable: don't leave an older version behind.
    try {
      sessionStorage.removeItem(key)
    } catch {
      // Nothing more to do.
    }
  }
}

/** Forgets everything Sourcebooks remembered in this tab. */
export function forgetRagTab(): void {
  try {
    const keys: string[] = []
    for (let index = 0; index < sessionStorage.length; index += 1) {
      const key = sessionStorage.key(index)
      if (key?.startsWith(PREFIX)) keys.push(key)
    }
    for (const key of keys) sessionStorage.removeItem(key)
  } catch {
    // Unavailable storage holds nothing.
  }
}

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null

const hasLists = (value: Record<string, unknown>, ...keys: string[]) =>
  keys.every((key) => Array.isArray(value[key]))

function isRoll(value: unknown): boolean {
  return (
    isObject(value) &&
    typeof value.outcome === 'string' &&
    hasLists(value, 'rows', 'options', 'excluded', 'alternatives')
  )
}

function isTurn(value: unknown): value is RagTurn {
  if (!isObject(value)) return false
  switch (value.mode) {
    case 'answer':
      return typeof value.text === 'string' && hasLists(value, 'sources')
    case 'suggestion':
      return (
        typeof value.reply === 'string' &&
        hasLists(value, 'suggestions') &&
        (value.roll === undefined || value.roll === null || isRoll(value.roll))
      )
    case 'roll':
      return isRoll(value)
    default:
      return false
  }
}

function isStoredEntry(value: unknown): value is StoredEntry {
  if (!isObject(value)) return false
  switch (value.kind) {
    case 'question':
      return typeof value.text === 'string'
    case 'turn':
      return isTurn(value.turn)
    case 'cancelled':
      return true
    default:
      return false
  }
}

/** The newest entries that fit the caps, starting at a question. */
export function capTranscript(entries: readonly StoredEntry[]): StoredEntry[] {
  const kept = entries.slice(-MAX_ENTRIES)
  const sizes = kept.map((entry) => JSON.stringify(entry).length + 1)
  let total = sizes.reduce((sum, size) => sum + size, 1)
  let start = 0
  while (start < kept.length && total > MAX_CHARS) {
    total -= sizes[start] ?? 0
    start += 1
  }
  const first = kept.findIndex((entry, index) => index >= start && entry.kind === 'question')
  return first < 0 ? [] : kept.slice(first)
}

/**
 * A conversation's stored transcript; empty if there is none or it isn't one. A question left
 * without an answer (the page was left while it was being written) reads as cancelled.
 */
export function loadTranscript(conversation: string): StoredEntry[] {
  const raw = readStored(transcriptKey(conversation))
  if (!raw) return []
  let parsed: unknown
  try {
    parsed = JSON.parse(raw)
  } catch {
    return []
  }
  if (!Array.isArray(parsed) || !parsed.every(isStoredEntry)) return []
  const entries = capTranscript(parsed)
  if (entries.at(-1)?.kind === 'question') entries.push({ kind: 'cancelled' })
  return entries
}

/** Stores a conversation's transcript (capped); an empty one is removed. */
export function saveTranscript(conversation: string, entries: readonly StoredEntry[]): void {
  const kept = capTranscript(entries)
  writeStored(transcriptKey(conversation), kept.length > 0 ? JSON.stringify(kept) : null)
}

export function clearTranscript(conversation: string): void {
  writeStored(transcriptKey(conversation), null)
}
