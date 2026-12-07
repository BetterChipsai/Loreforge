import type { RagEntity, RagLookup, RagTurn } from './api/client'

export type Card =
  | { kind: 'turn'; turn: RagTurn }
  | { kind: 'lookup'; lookup: RagLookup }
  | { kind: 'entity'; entity: RagEntity }

const LOOKUP_KINDS = ['statblock', 'field', 'faceted', 'disambiguation', 'notFound', 'unknown']
const ROLL_OUTCOMES = [
  'hit',
  'unreliableText',
  'missing',
  'ambiguous',
  'refused',
  'clarify',
  'notFound',
  'notRolled',
  'unknown',
]
const ANSWER_KINDS = ['answer', 'notFound', 'unknown']
const SUGGESTION_KINDS = ['suggestion', 'notFound', 'unknown']

const isObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value)
const isString = (value: unknown): value is string => typeof value === 'string'
const isObjects = (value: unknown): boolean => Array.isArray(value) && value.every(isObject)

function isEntitySummary(value: unknown): boolean {
  return (
    isObject(value) &&
    isString(value.id) &&
    isString(value.name) &&
    isString(value.kind) &&
    Array.isArray(value.pages)
  )
}

function isRoll(value: unknown): boolean {
  return (
    isObject(value) &&
    isString(value.outcome) &&
    ROLL_OUTCOMES.includes(value.outcome) &&
    isString(value.message) &&
    isString(value.lead) &&
    isString(value.dice) &&
    isString(value.valueSource) &&
    isString(value.status) &&
    isString(value.caveat) &&
    isObjects(value.rows) &&
    isObjects(value.options) &&
    isObjects(value.excluded) &&
    isObjects(value.alternatives)
  )
}

function isTurn(value: Record<string, unknown>): boolean {
  switch (value.mode) {
    case 'answer':
      return (
        isString(value.kind) &&
        ANSWER_KINDS.includes(value.kind) &&
        isString(value.text) &&
        isObjects(value.sources)
      )
    case 'suggestion':
      return (
        isString(value.kind) &&
        SUGGESTION_KINDS.includes(value.kind) &&
        isString(value.reply) &&
        isObjects(value.suggestions) &&
        (value.roll == null || isRoll(value.roll))
      )
    case 'roll':
      return isRoll(value)
    default:
      return false
  }
}

/**
 * The stored result of a Sourcebooks tool, as the server keeps it. It is checked, not trusted: a
 * corrupt or newer object reads as no card, so a bad row never breaks the thread.
 */
export function parseCard(tool: string, card: unknown): Card | null {
  if (!isObject(card)) return null
  switch (tool) {
    case 'ask_sourcebooks':
      return isTurn(card) ? { kind: 'turn', turn: card as unknown as RagTurn } : null
    case 'lookup_rules':
      return isString(card.kind) &&
        LOOKUP_KINDS.includes(card.kind) &&
        isString(card.text) &&
        isObjects(card.candidates) &&
        (card.entity == null || isEntitySummary(card.entity))
        ? { kind: 'lookup', lookup: card as unknown as RagLookup }
        : null
    case 'get_rules_entity':
      return isEntitySummary(card.entity) && isString(card.text)
        ? { kind: 'entity', entity: card as unknown as RagEntity }
        : null
    default:
      return null
  }
}
