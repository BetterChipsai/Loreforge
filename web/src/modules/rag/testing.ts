/**
 * Test helpers for the Sourcebooks module: the contract's example answers (modules/dnd-rag/contract)
 * as the gateway sends them (camelCase), and a render with a fresh query client. Only tests import
 * this file.
 */
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render } from '@testing-library/react'
import { createElement, type ReactElement } from 'react'

import type {
  RagEntity,
  RagEntitySummary,
  RagJob,
  RagLookup,
  RagRoll,
  RagStatus,
  RagTurn,
} from './api/client'

export function renderWithClient(ui: ReactElement) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return { client, ...render(createElement(QueryClientProvider, { client }, ui)) }
}

/** What `openapi-fetch` resolves to for a successful answer. */
export function ok<T>(data: T, status = 200) {
  return { data, response: { ok: true, status, statusText: 'OK' } as Response }
}

/** What `openapi-fetch` resolves to for an error answer with the server's envelope. */
export function fail(status: number, code: string, message = code) {
  return {
    error: { error: { code, message } },
    response: { ok: false, status, statusText: code } as Response,
  }
}

export const status: RagStatus = {
  configured: true,
  reachable: true,
  ready: true,
  outdated: false,
  version: '0.1.0',
  llm: { enabled: true, model: 'inkling-2-mini:26b-a5b', available: true },
  stats: { entities: 5, byKind: { creature: 3, spell: 1, table: 2 }, files: 2, needsReview: 1, passages: 24 },
  ingest: { running: null, queued: 0 },
  maxUploadMb: 1536,
}

export const STATBLOCK = [
  'Ash Wyrmling',
  'Small dragon, unaligned',
  '',
  'Armor Class 14 (natural armor)',
  'Hit Points 22 (4d6 + 8)',
  'Speed 30 ft., fly 60 ft.',
].join('\n')

export const ashWyrmling: RagEntitySummary = {
  id: 'example-bestiary-a34e3167-creature-ash-wyrmling-p12',
  name: 'Ash Wyrmling',
  kind: 'creature',
  cr: 2,
  provenance: 'digital',
  needsReview: false,
  pages: [12],
  sourcePdf: 'Example Bestiary.pdf',
  bookId: 'example-bestiary-a34e3167',
  exportable: true,
}

export const entity: RagEntity = {
  entity: ashWyrmling,
  text: STATBLOCK,
  citation: '[Example Bestiary.pdf p.12]',
}

export const lookupStatblock: RagLookup = {
  query: 'ash wyrmling',
  kind: 'statblock',
  stage: 'exact',
  text: STATBLOCK,
  citation: '[Example Bestiary.pdf p.12]',
  resolvedFrom: 'ash wyrmling',
  entity: ashWyrmling,
  candidates: [],
}

export const lookupField: RagLookup = {
  query: 'ash wyrmling swim speed',
  kind: 'field',
  stage: 'exact',
  text: 'Ash Wyrmling: the statblock lists no swim speed (Speed 30 ft., fly 60 ft.).',
  citation: '[Example Bestiary.pdf p.12]',
  resolvedFrom: 'ash wyrmling',
  entity: ashWyrmling,
  candidates: [],
}

export const lookupDisambiguation: RagLookup = {
  query: 'ash',
  kind: 'disambiguation',
  stage: 'fuzzy',
  text: 'Several entries match “ash”. Did you mean one of these?',
  citation: null,
  resolvedFrom: null,
  entity: null,
  candidates: [
    {
      id: 'example-bestiary-a34e3167-creature-ash-wyrmling-p12',
      name: 'Ash Wyrmling',
      cr: 2,
      citation: '[Example Bestiary.pdf p.12]',
      score: 0.912,
      stage: 'fuzzy',
    },
    {
      id: 'example-bestiary-a34e3167-creature-ash-drake-p13',
      name: 'Ash Drake',
      cr: 5,
      citation: '[Example Bestiary.pdf p.13]',
      score: 0.871,
      stage: 'fuzzy',
    },
  ],
}

export const lookupNotFound: RagLookup = {
  query: 'grskvel doombeast',
  kind: 'notFound',
  stage: 'semantic',
  text: '“grskvel doombeast” is not in your library.',
  citation: null,
  resolvedFrom: null,
  entity: null,
  candidates: [
    {
      id: 'example-bestiary-a34e3167-creature-cinder-wisp-p14',
      name: 'Cinder Wisp',
      cr: 0.5,
      citation: '[Example Bestiary.pdf p.14]',
      score: 0.402,
      stage: 'semantic',
    },
  ],
}

export const answerTurn: RagTurn = {
  mode: 'answer',
  kind: 'answer',
  text:
    'An ash wyrmling’s Cinder Breath recharges on a 5 or 6 [Example Bestiary.pdf p.12]. Creatures caught ' +
    'in the cone make a DC 12 Constitution save [Example Bestiary.pdf p.12–13].\n\nSources:\n' +
    '[Example Bestiary.pdf p.12–13]',
  sources: [
    {
      citation: '[Example Bestiary.pdf p.12]',
      sourcePdf: 'Example Bestiary.pdf',
      bookId: 'example-bestiary-a34e3167',
      page: 12,
    },
    {
      citation: '[Example Bestiary.pdf p.13]',
      sourcePdf: 'Example Bestiary.pdf',
      bookId: 'example-bestiary-a34e3167',
      page: 13,
    },
  ],
}

export const suggestionTurn: RagTurn = {
  mode: 'suggestion',
  kind: 'suggestion',
  reply: 'Two creatures from your library fit a fiery ambush for a level 3 party.',
  queryUsed: 'fire creature ambush low level',
  suggestions: [
    {
      id: 'example-bestiary-a34e3167-creature-ash-wyrmling-p12',
      name: 'Ash Wyrmling',
      kind: 'creature',
      cr: 2,
      citation: '[Example Bestiary.pdf p.12]',
      reason: 'Its Cinder Breath suits an ambush from cover.',
      summary: 'Small dragon, CR 2',
      needsReview: false,
    },
    {
      id: 'example-bestiary-a34e3167-creature-cinder-wisp-p14',
      name: 'Cinder Wisp',
      kind: 'creature',
      cr: 0.5,
      citation: '[Example Bestiary.pdf p.14]',
      reason: 'Several wisps can harry the party.',
      summary: 'Tiny elemental, CR 1/2',
      needsReview: true,
    },
  ],
  roll: null,
}

const TABLE = 'tables-road-encounters-78c20092-table-road-encounters-p4'
const NIGHT_TABLE = 'tables-road-encounters-78c20092-table-night-road-encounters-p5'

export const rollHit: RagRoll = {
  outcome: 'hit',
  message: 'You rolled 7 on Road Encounters (1d8).',
  lead: 'Rolling on Road Encounters.',
  table: { id: TABLE, name: 'Road Encounters', citation: '[Tables/Road Encounters.pdf p.4]' },
  dice: '1d8',
  diceSource: 'stored',
  value: 7,
  valueSource: 'rng',
  status: 'ok',
  caveat: '',
  rows: [
    { lo: 7, hi: 7, key: '7', text: 'A cart with a broken wheel blocks the road.', page: 4, match: true },
  ],
  source: { entityId: TABLE, page: 4 },
  options: [],
  excluded: [],
  alternatives: [
    {
      card: 2,
      id: NIGHT_TABLE,
      name: 'Night Road Encounters',
      citation: '[Tables/Road Encounters.pdf p.5]',
      say: 'roll the second one',
    },
  ],
}

export const rollClarify: RagRoll = {
  outcome: 'clarify',
  message: 'Several tables fit. Which one should I roll on?',
  lead: '',
  table: null,
  dice: '',
  diceSource: 'stored',
  value: null,
  valueSource: 'rng',
  status: '',
  caveat: '',
  rows: [],
  source: null,
  options: [
    {
      id: TABLE,
      name: 'Road Encounters',
      citation: '[Tables/Road Encounters.pdf p.4]',
      die: '1d8',
      preview: 'A merchant asks for directions to the nearest town.',
      rollable: true,
      note: '',
    },
    {
      id: NIGHT_TABLE,
      name: 'Night Road Encounters',
      citation: '[Tables/Road Encounters.pdf p.5]',
      die: '1d6',
      preview: 'Lanterns bob in the distance, then go out.',
      rollable: true,
      note: '',
    },
  ],
  excluded: [
    {
      id: 'tables-road-encounters-78c20092-table-road-names-p9',
      name: 'Road Names',
      citation: '[Tables/Road Encounters.pdf p.9]',
      why: 'the dice column is unreadable',
    },
  ],
  alternatives: [],
}

export const jobQueued: RagJob = {
  id: '3f2a9c1b7d4e',
  status: 'queued',
  files: ['New Grimoire.pdf'],
  entities: null,
  error: null,
  createdAt: '2026-10-10T08:00:00Z',
  finishedAt: null,
}

export const jobDone: RagJob = {
  ...jobQueued,
  status: 'done',
  entities: 42,
  finishedAt: '2026-10-10T08:02:01Z',
}

/** An upload the service found to be a copy of a book it has (`duplicate_of`): done, nothing added. */
export const jobDuplicate: RagJob = {
  id: '5d7c3e9a1f20',
  status: 'done',
  files: ['Example Bestiary Copy.pdf'],
  entities: 0,
  error: null,
  duplicateOf: 'Example Bestiary.pdf',
  createdAt: '2026-10-08T08:00:00Z',
  finishedAt: '2026-10-08T08:01:02Z',
}

export const jobFailed: RagJob = {
  id: '0b8e6d2c5a91',
  status: 'error',
  files: ['Broken Scan.pdf'],
  entities: null,
  error: 'The PDF could not be opened.',
  createdAt: '2026-10-09T08:00:00Z',
  finishedAt: '2026-10-09T08:00:03Z',
}
