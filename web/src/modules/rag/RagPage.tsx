import { useQuery } from '@tanstack/react-query'
import { useTranslation } from 'react-i18next'

import { useViewerScope } from '@/api/viewer'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

import { ragStatusQuery } from './api/client'

/** Sourcebooks (stub while the module is wired up). */
export default function RagPage() {
  const { t } = useTranslation('rag')
  useDocumentTitle(t('name'))
  const scope = useViewerScope()
  const status = useQuery(ragStatusQuery(scope))
  return (
    <div className="flex max-w-4xl flex-col gap-6">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('name')}</h1>
      <p>{status.data?.ready ? t('status.ready') : t('status.checking')}</p>
    </div>
  )
}
