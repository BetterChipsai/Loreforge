import { useTranslation } from 'react-i18next'

/** Formats timestamps in the interface language (e.g. "24 Sept 2026, 14:05"). */
export function useDateTime(): (iso: string) => string {
  const { i18n } = useTranslation()
  const formatter = new Intl.DateTimeFormat(i18n.resolvedLanguage ?? 'en', {
    dateStyle: 'medium',
    timeStyle: 'short',
  })
  return (iso: string) => formatter.format(new Date(iso))
}
