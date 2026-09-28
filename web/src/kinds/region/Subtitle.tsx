import { useTranslation } from 'react-i18next'

import type { PageView } from '@/api/content'

import type { Choice } from '../fields/values'
import { type SheetData, slotOf } from '../sheet'
import { useKindText } from '../text'

function isChoice(value: unknown): value is Choice {
  if (typeof value !== 'object' || value === null) return false
  const choice = value as Record<string, unknown>
  return typeof choice.key === 'string' || typeof choice.other === 'string'
}

/**
 * "Kingdom or nation · Pronounced AL-der-moor": what kind of place a region is and how to say its
 * name, read before the infobox. It shows only what the server sent, so a hidden type or
 * pronunciation is simply absent (INV-4). The page header styles the line.
 */
export function RegionSubtitle({ sheet }: { page: PageView; sheet: SheetData }) {
  const { t } = useTranslation('kinds')
  const text = useKindText()
  const type = slotOf(sheet, 'quickFacts', 'regionType')?.value
  const pronunciation = slotOf(sheet, 'quickFacts', 'pronunciation')?.value
  const parts: string[] = []
  if (isChoice(type)) parts.push('key' in type ? text.option('region', 'regionType', type.key) : type.other)
  if (typeof pronunciation === 'string' && pronunciation.trim())
    parts.push(t('region.subtitle.pronounced', { pronunciation }))
  if (parts.length === 0) return null
  return <span>{parts.join(' · ')}</span>
}
