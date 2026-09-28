import { useTranslation } from 'react-i18next'

import type { PageView } from '@/api/content'

import type { InWorldDate } from '../fields/values'
import { type SheetData, slotOf } from '../sheet'

/** "Session 3 · 1st to 3rd of Emberfall": the number and in-world dates the viewer may see. */
export function SessionSubtitle({ sheet }: { page: PageView; sheet: SheetData }) {
  const { t } = useTranslation()
  const number = slotOf(sheet, 'session', 'number')?.value
  const start = (slotOf(sheet, 'session', 'inWorldStart')?.value as InWorldDate | undefined)?.display
  const end = (slotOf(sheet, 'session', 'inWorldEnd')?.value as InWorldDate | undefined)?.display
  const parts: string[] = []
  if (typeof number === 'number') parts.push(t('sheet.sessionNumber', { number }))
  if (start && end && start !== end) parts.push(t('sheet.dateRange', { start, end }))
  else if (start ?? end) parts.push(start ?? end ?? '')
  if (parts.length === 0) return null
  return <span>{parts.join(' · ')}</span>
}
