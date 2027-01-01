import { useTranslation } from 'react-i18next'

/**
 * Formats a length of time in the interface language with its two largest units ("3 hr, 12 min",
 * "4 min", "38 sec"): minutes from a minute on, seconds only below that.
 */
export function formatDuration(ms: number, language: string): string {
  const part = (value: number, unit: 'hour' | 'minute' | 'second') =>
    new Intl.NumberFormat(language, { style: 'unit', unit, unitDisplay: 'short' }).format(value)
  const seconds = Math.round(ms / 1000)
  if (seconds < 60) return part(seconds, 'second')
  const minutes = Math.round(seconds / 60)
  if (minutes < 60) return part(minutes, 'minute')
  const rest = minutes % 60
  const hours = part((minutes - rest) / 60, 'hour')
  return rest === 0 ? hours : `${hours} ${part(rest, 'minute')}`
}

export function useDuration(): (ms: number) => string {
  const { i18n } = useTranslation()
  const language = i18n.resolvedLanguage ?? 'en'
  return (ms: number) => formatDuration(ms, language)
}
