import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { AudioLines } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { transcriptsQuery } from '@/api/transcripts'
import { useViewerScope } from '@/api/viewer'

import { navLinkClass } from './styles'

/**
 * A DM's sidebar entry to the transcripts (ADR-164), while speech to text is installed or there are
 * transcripts from when it was.
 */
export function TranscriptsNavLink({ onNavigate }: { onNavigate?: (() => void) | undefined }) {
  const { t } = useTranslation('transcripts')
  const scope = useViewerScope()
  const all = useQuery({ ...transcriptsQuery(scope), enabled: scope.isDm }).data
  if (!all || (all.module.state === 'notInstalled' && all.transcripts.length === 0)) return null
  return (
    <Link to="/transcripts" className={navLinkClass} onClick={onNavigate}>
      <AudioLines aria-hidden />
      {t('nav')}
    </Link>
  )
}
