import { useTranslation } from 'react-i18next'

const MINUTE = 60_000
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR

/** Midnight at the start of the local calendar day `time` falls on. */
function startOfDay(time: number): number {
  return new Date(time).setHours(0, 0, 0, 0)
}

/**
 * When something changed, the way people say it: "now", "5 minutes ago", "yesterday", and a plain
 * date once it's a week old. From a day on, days follow the calendar: Saturday morning is "2 days
 * ago" on Monday morning, not "yesterday". A time a little ahead of this device's clock reads as
 * "now".
 */
export function relativeTime(iso: string, now: number, locale: string): string {
  const then = new Date(iso).getTime()
  const ago = Math.max(now - then, 0)
  const words = new Intl.RelativeTimeFormat(locale, { numeric: 'auto' })
  if (ago < MINUTE) return words.format(0, 'second')
  if (ago < HOUR) return words.format(-Math.trunc(ago / MINUTE), 'minute')
  if (ago < DAY) return words.format(-Math.trunc(ago / HOUR), 'hour')
  // Rounded, since a day with a daylight saving change is an hour shorter or longer.
  const days = Math.round((startOfDay(now) - startOfDay(then)) / DAY)
  if (days < 7) return words.format(-days, 'day')
  return new Intl.DateTimeFormat(locale, { dateStyle: 'medium' }).format(then)
}

/**
 * `relativeTime` in the interface language. `now` is when the list was fetched (the query's
 * `dataUpdatedAt`), so the words move on with every refetch and rendering stays pure.
 */
export function useRelativeTime(now: number): (iso: string) => string {
  const { i18n } = useTranslation()
  const locale = i18n.resolvedLanguage ?? 'en'
  return (iso: string) => relativeTime(iso, now, locale)
}
