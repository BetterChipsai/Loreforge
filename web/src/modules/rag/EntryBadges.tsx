import { TriangleAlert } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { Badge } from '@/components/ui/badge'

import { formatCr, useKindLabel } from './format'

/** What kind of entry it is, its challenge rating, and whether its text needs checking. */
export function EntryBadges({
  kind,
  cr,
  scanned = false,
  needsReview,
}: {
  kind: string
  cr?: number | null | undefined
  scanned?: boolean
  needsReview: boolean
}) {
  const { t } = useTranslation('rag')
  const kindLabel = useKindLabel()
  return (
    <span className="inline-flex flex-wrap items-center gap-1.5">
      <Badge>{kindLabel(kind)}</Badge>
      {cr != null ? <Badge tone="muted">{t('entry.cr', { cr: formatCr(cr) })}</Badge> : null}
      {scanned ? <Badge tone="muted">{t('entry.ocr')}</Badge> : null}
      {needsReview ? (
        <Badge>
          <TriangleAlert className="mr-1 size-3 text-wax" aria-hidden />
          {t('entry.needsReview')}
        </Badge>
      ) : null}
    </span>
  )
}
