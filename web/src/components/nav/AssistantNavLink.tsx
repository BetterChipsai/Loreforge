import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Sparkles } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { chatStatusQuery } from '@/api/assistant'
import { useViewerScope } from '@/api/viewer'

import { navLinkClass } from './styles'

/**
 * The sidebar's entry to the assistant, for players and DMs (also while viewing as a player). It
 * exists only when the server has a model: nothing shows while that is unknown or when it isn't.
 */
export function AssistantNavLink({ onNavigate }: { onNavigate?: (() => void) | undefined }) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const status = useQuery(chatStatusQuery(scope))
  if (!status.data?.available) return null
  return (
    <Link to="/assistant" className={navLinkClass} onClick={onNavigate}>
      <Sparkles aria-hidden />
      {t('nav.assistant')}
    </Link>
  )
}
