import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Users } from 'lucide-react'
import { useId } from 'react'
import { useTranslation } from 'react-i18next'

import { meQueryOptions } from '@/api/session'

const linkClass =
  'flex items-center gap-2 rounded-sm px-2 py-1.5 text-sm text-ink hover:bg-ink/6 data-[status=active]:bg-ink/6 data-[status=active]:font-medium [&_svg]:size-4'

/** Navigation tree. Filled per milestone: articles (M3), regions, characters, sessions (M4), maps (M6). */
export function SidebarNav({ onNavigate }: { onNavigate?: () => void }) {
  const { t } = useTranslation()
  const { data: me } = useQuery(meQueryOptions)
  // Rendered twice on phones (sidebar and drawer), so ids must be unique per instance.
  const adminHeading = useId()

  return (
    <nav aria-label={t('nav.label')} className="flex flex-col gap-6 p-4">
      <p className="text-sm text-muted">{t('nav.empty')}</p>
      {me?.role === 'dm' ? (
        <section aria-labelledby={adminHeading} className="flex flex-col gap-1">
          <h2 id={adminHeading} className="px-2 text-sm font-medium text-muted">
            {t('nav.adminSection')}
          </h2>
          <Link to="/admin/players" className={linkClass} onClick={onNavigate}>
            <Users aria-hidden />
            {t('nav.players')}
          </Link>
        </section>
      ) : null}
    </nav>
  )
}
