import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import { SPEECH_MODULE, transcriptsQuery } from '@/api/transcripts'
import { useViewerScope } from '@/api/viewer'
import { ModuleCard } from '@/components/admin/ModuleCard'
import { ModuleInstallPanel } from '@/components/admin/ModuleInstallPanel'

/** Speech to text on Admin → Modules (ADR-164): what it does, and installing it. */
export function SpeechCard() {
  const { t } = useTranslation('transcripts')
  const scope = useViewerScope()
  const all = useQuery({ ...transcriptsQuery(scope), enabled: scope.isDm }).data
  return (
    <ModuleCard title={t('card.title')}>
      <p className="max-w-[68ch] text-sm text-muted">{t('card.intro')}</p>
      <ModuleInstallPanel
        moduleKey={SPEECH_MODULE}
        name={t('card.title')}
        texts={{
          installIntro: t('card.installIntro'),
          uninstallBody: t('card.uninstallBody'),
          deleteLibrary: t('card.deleteLibrary'),
          noGpu: t('card.noGpu'),
        }}
      />
      {all && all.module.state !== 'notInstalled' ? (
        <Link to="/transcripts" className="self-start text-sm underline">
          {t('card.open')}
        </Link>
      ) : null}
    </ModuleCard>
  )
}
