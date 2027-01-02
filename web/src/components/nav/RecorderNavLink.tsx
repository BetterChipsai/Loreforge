import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Mic } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { recorderModuleQuery } from '@/api/recorder'
import { useViewerScope } from '@/api/viewer'

import { navLinkClass } from './styles'

/**
 * The sidebar's link to the recordings (ADR-165), for DMs in their own view: while the Discord
 * recorder is on, and as long as there are recordings. Rendered only there, so nobody else asks.
 */
export function RecorderNavLink({ onNavigate }: { onNavigate?: (() => void) | undefined }) {
  const { t } = useTranslation('recorder')
  const scope = useViewerScope()
  const module = useQuery({ ...recorderModuleQuery(scope), enabled: scope.isDm })
  if (!module.data?.enabled && !module.data?.hasRecordings) return null
  return (
    <Link to="/recordings" className={navLinkClass} onClick={onNavigate}>
      <Mic aria-hidden />
      {t('nav')}
    </Link>
  )
}
