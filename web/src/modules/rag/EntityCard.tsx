import { Download, FileImage } from 'lucide-react'
import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { Button } from '@/components/ui/button'

import { entitySourceUrl, foundryEntityUrl, type RagEntitySummary } from './api/client'
import { EntryBadges } from './EntryBadges'
import { useStageLabel } from './format'
import { PageDialog } from './PageDialog'
import { SourceImage } from './SourceImage'

/**
 * An entry of the library with its text verbatim, as printed in the book: the picture of it on its
 * page, its whole pages, and (for kinds Foundry knows) a Foundry VTT document.
 */
export function EntityCard({
  entity,
  text,
  citation,
  resolvedFrom,
  stage,
}: {
  entity: RagEntitySummary
  text: string
  citation: string | null | undefined
  /** The name a lookup was resolved from, and how it matched. */
  resolvedFrom?: string | null | undefined
  stage?: string | undefined
}) {
  const { t } = useTranslation('rag')
  const stageLabel = useStageLabel()
  const headingId = useId()
  const [showSource, setShowSource] = useState(false)
  const [pagesOpen, setPagesOpen] = useState(false)
  const resolved =
    resolvedFrom && resolvedFrom.trim().toLowerCase() !== entity.name.trim().toLowerCase()
      ? resolvedFrom
      : null

  return (
    <article aria-labelledby={headingId} className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <h3 id={headingId} className="font-serif text-xl font-semibold">
          {entity.name}
        </h3>
        <EntryBadges
          kind={entity.kind}
          cr={entity.cr}
          scanned={entity.provenance === 'ocrDerived'}
          needsReview={entity.needsReview}
        />
      </div>
      {citation ? <p className="font-mono text-xs text-muted">{citation}</p> : null}
      {resolved ? (
        <p className="text-sm text-muted">
          {t('entry.resolved', { name: entity.name, query: resolved, how: stageLabel(stage ?? '') })}
        </p>
      ) : null}
      <pre className="overflow-x-auto rounded-sm border border-line bg-surface p-3 font-mono text-sm break-words whitespace-pre-wrap">
        {text}
      </pre>
      <div className="flex flex-wrap gap-2">
        <Button size="sm" aria-expanded={showSource} onClick={() => setShowSource((shown) => !shown)}>
          <FileImage aria-hidden />
          {showSource ? t('entry.hideSource') : t('entry.showSource')}
        </Button>
        {entity.pages.length > 0 ? (
          <Button size="sm" aria-haspopup="dialog" onClick={() => setPagesOpen(true)}>
            {t('entry.wholePages')}
          </Button>
        ) : null}
        {entity.exportable ? (
          <Button asChild size="sm">
            <a href={foundryEntityUrl(entity.id)} download>
              <Download aria-hidden />
              {t('entry.foundry')}
            </a>
          </Button>
        ) : null}
      </div>
      {showSource ? (
        <SourceImage
          key={entity.id}
          src={entitySourceUrl(entity.id)}
          alt={t('entry.sourceAlt', { name: entity.name, book: entity.sourcePdf })}
        />
      ) : null}
      <PageDialog
        open={pagesOpen}
        onOpenChange={setPagesOpen}
        book={entity.sourcePdf}
        pages={entity.pages.map((page) => ({ page, src: entitySourceUrl(entity.id, page) }))}
      />
    </article>
  )
}
