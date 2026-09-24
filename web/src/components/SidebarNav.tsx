import { useTranslation } from 'react-i18next'

/** Navigation tree. Filled per milestone: articles (M3), regions, characters, sessions (M4), maps (M6). */
export function SidebarNav() {
  const { t } = useTranslation()
  return (
    <nav aria-label={t('nav.label')} className="p-4">
      <p className="text-sm text-muted">{t('nav.empty')}</p>
    </nav>
  )
}
