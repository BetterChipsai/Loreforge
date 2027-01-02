import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import type { Transcripts } from '@/api/transcripts'
import { Alert } from '@/components/ui/alert'

/** Why no recordings can be added now. Nothing shows while they can. */
export function ModuleNotice({ module }: { module: Transcripts['module'] }) {
  const { t } = useTranslation('transcripts')
  if (module.state === 'ready') return null
  if (module.state === 'unavailable') return <Alert tone="warning">{t('module.unavailable')}</Alert>
  return (
    <Alert>
      {t('module.notInstalled')}{' '}
      <Link to="/admin/modules" className="underline">
        {t('module.install')}
      </Link>
    </Alert>
  )
}
