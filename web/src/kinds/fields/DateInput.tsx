import { useId } from 'react'
import { useTranslation } from 'react-i18next'

import { Input } from '@/components/ui/input'

import type { InWorldDate } from './values'

/** What the server accepts (`domain::dates`): years within ±1,000,000,000, months and days 1–99. */
const RANGE = {
  year: [-1_000_000_000, 1_000_000_000],
  month: [1, 99],
  day: [1, 99],
} as const

/**
 * An in-world date (SPEC §5.4): the text as the world writes it, plus optional year, month and day
 * that put dates in order. Kept apart from the rich-text editor so read views stay light.
 */
export function WorldDateInput({
  value,
  onChange,
  labelledBy,
}: {
  value: unknown
  onChange: (value: unknown) => void
  /** The id of the field's visible label. */
  labelledBy: string
}) {
  const { t } = useTranslation()
  const id = useId()
  const date = value as InWorldDate | undefined
  const parts = date?.parts
  const update = (next: Partial<InWorldDate>, nextParts?: InWorldDate['parts'] | null) => {
    const display = next.display ?? date?.display ?? ''
    const merged = nextParts === null ? undefined : (nextParts ?? parts)
    if (!display.trim()) return onChange(undefined)
    onChange({ sortKey: date?.sortKey ?? 0, display, ...(merged ? { parts: merged } : {}) })
  }
  const numberPart = (key: 'year' | 'month' | 'day', raw: string) => {
    const parsed = Number.parseInt(raw, 10)
    const base = parts ?? { year: 0 }
    if (key === 'year' && Number.isNaN(parsed)) return update({}, null)
    const next = { ...base, [key]: Number.isNaN(parsed) ? undefined : parsed }
    if (next.month === undefined) delete next.day
    update({}, next)
  }
  return (
    <div role="group" aria-labelledby={labelledBy} className="flex flex-col gap-2">
      <Input
        aria-labelledby={labelledBy}
        placeholder={t('sheet.dateDisplay')}
        maxLength={100}
        value={date?.display ?? ''}
        onChange={(event) => update({ display: event.target.value })}
      />
      <div className="flex flex-wrap items-center gap-2 text-sm">
        {(['year', 'month', 'day'] as const).map((key) => (
          <label key={key} className="inline-flex items-center gap-1.5">
            <span id={`${id}-${key}`}>{t(`sheet.date.${key}`)}</span>
            <Input
              type="number"
              step={1}
              min={RANGE[key][0]}
              max={RANGE[key][1]}
              className="h-8 w-24"
              // Named with the field ("Date of birth Year"), so each date's parts are told apart.
              aria-labelledby={`${labelledBy} ${id}-${key}`}
              value={parts?.[key] !== undefined ? String(parts[key]) : ''}
              disabled={
                !date?.display || (key !== 'year' && !parts) || (key === 'day' && parts?.month === undefined)
              }
              onChange={(event) => numberPart(key, event.target.value)}
            />
          </label>
        ))}
      </div>
      <p className="text-xs text-muted">{t('sheet.date.hint')}</p>
    </div>
  )
}
