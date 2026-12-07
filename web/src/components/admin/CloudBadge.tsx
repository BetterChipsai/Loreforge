import { useTranslation } from 'react-i18next'

/** The small marker shown wherever the cloud model is on: what is asked goes to Anthropic (ADR-155). */
export function CloudBadge() {
  const { t } = useTranslation()
  return (
    <span className="rounded-sm border border-wax/50 px-1.5 py-0.5 text-xs font-medium">
      {t('admin.modules.assistant.cloud.badge')}
    </span>
  )
}
