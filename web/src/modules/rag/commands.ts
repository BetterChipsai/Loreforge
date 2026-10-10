import type { RagRoll } from './api/client'

/**
 * What the service understands as "roll again" and as picking one of the tables it offered. These
 * are commands of its protocol (English, whatever the interface language), not interface copy: the
 * transcript shows a label in the interface language instead.
 */
export const ROLL_AGAIN = 'roll again'

export function pickCommand(roll: RagRoll, index: number): string {
  return roll.valueSource === 'user' && roll.value != null
    ? `I rolled a ${roll.value} on table #${index + 1}`
    : `roll #${index + 1}`
}

/** Sends `message` to the conversation; the transcript shows `label` for it. */
export type Say = (message: string, label: string) => void
