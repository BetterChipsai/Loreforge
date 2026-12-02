import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { CircleArrowUp } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { updateStatusQuery } from '@/api/updates'
import { useViewerScope } from '@/api/viewer'

import { navLinkClass } from './styles'

/**
 * The sidebar's link to Admin → Updates, with a small badge while a newer release is known. The
 * status it reads never makes the server ask GitHub, and it isn't polled here: only the Updates
 * page polls it, while an install runs. Rendered for DMs in their own view, so only they fetch it.
 */
export function UpdatesNavLink({ onNavigate }: { onNavigate?: (() => void) | undefined }) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const status = useQuery({ ...updateStatusQuery(scope), enabled: scope.isDm })
  const available = Boolean(status.data?.available)
  return (
    <Link to="/admin/updates" className={navLinkClass} onClick={onNavigate}>
      <CircleArrowUp aria-hidden />
      {t('nav.updates')}
      {available ? (
        <>
          {' '}
          <span className="ml-auto size-2 shrink-0 rounded-full bg-verdigris" aria-hidden />
          <span className="sr-only">{t('nav.updateAvailable')}</span>
        </>
      ) : null}
    </Link>
  )
}
