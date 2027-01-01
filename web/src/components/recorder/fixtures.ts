import type { Recording, RecorderModule, Recordings } from '@/api/recorder'

/** The recorder as a new instance has it: off, without a token. */
export function recorderModule(change: Partial<RecorderModule> = {}): RecorderModule {
  return { enabled: false, state: 'off', servers: [], recording: false, hasRecordings: false, ...change }
}

/** Signed in, and on one server. */
export function onlineRecorder(change: Partial<RecorderModule> = {}): RecorderModule {
  return recorderModule({
    enabled: true,
    state: 'online',
    tokenHint: 'wxyz',
    bot: {
      id: '901',
      name: 'Scribe',
      inviteUrl: 'https://discord.com/oauth2/authorize?client_id=901',
      needsCodeGrant: false,
    },
    servers: [{ id: '100', name: 'The table', commands: true }],
    ...change,
  })
}

export function recording(change: Partial<Recording> = {}): Recording {
  return {
    id: '0193f0c2-a8e7-7d10-b5c1-e0a1b2c3d4e5',
    server: 'The table',
    channel: 'Game night',
    startedAt: new Date(2027, 0, 1, 20, 15).getTime(),
    startedBy: 'Mira',
    durationMs: (3 * 60 + 12) * 60_000,
    ended: 'stopped',
    sizeBytes: 150 * 1024 * 1024,
    tracks: [
      { id: '1', name: 'Mira', sizeBytes: 100 * 1024 * 1024, spokenMs: 62 * 60_000 },
      { id: '2', name: 'Tobin', sizeBytes: 50 * 1024 * 1024, spokenMs: 31 * 60_000 },
    ],
    ...change,
  }
}

export function recordings(change: Partial<Recordings> = {}): Recordings {
  return { enabled: true, recordings: [], freeBytes: 12 * 1024 ** 3, ...change }
}
