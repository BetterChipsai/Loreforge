import type { PageView } from '@/api/content'

import { textOf } from '../fields/values'
import { type SheetData, slotOf } from '../sheet'

/** The naming fields shown under a character's title, in order. */
const SUBTITLE_FIELDS = ['epithet', 'pronunciation'] as const

/**
 * "the Wanderer · DUR-nan": the epithet and pronunciation under a character's title. It reads the
 * sheet the server already projected for the viewer, so a value they may not see is simply absent.
 * The page supplies the line's styling.
 */
export function CharacterSubtitle({ sheet }: { page: PageView; sheet: SheetData }) {
  const parts = SUBTITLE_FIELDS.map((field) => textOf(slotOf(sheet, 'naming', field)?.value).trim()).filter(
    (text) => text !== '',
  )
  if (parts.length === 0) return null
  return <span>{parts.join(' · ')}</span>
}
