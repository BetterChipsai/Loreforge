import { useId } from 'react'
import { useTranslation } from 'react-i18next'

import { Button } from '@/components/ui/button'

import type { RagSuggestion } from './api/client'
import { EntryBadges } from './EntryBadges'

/** An entry from the library that fits what the DM asked for, and why. */
export function SuggestionCard({
  suggestion,
  onView,
}: {
  suggestion: RagSuggestion
  onView: (entityId: string) => void
}) {
  const { t } = useTranslation('rag')
  const nameId = useId()
  return (
    <article
      aria-labelledby={nameId}
      className="flex flex-col gap-2 rounded-sm border border-line bg-surface p-3"
    >
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <h3 id={nameId} className="font-serif text-lg font-semibold">
          {suggestion.name}
        </h3>
        <EntryBadges kind={suggestion.kind} cr={suggestion.cr} needsReview={suggestion.needsReview} />
      </div>
      <p className="font-mono text-xs text-muted">{suggestion.citation}</p>
      {suggestion.summary ? <p className="text-sm">{suggestion.summary}</p> : null}
      {suggestion.reason ? (
        <div className="text-sm">
          <p className="text-xs font-medium text-muted">{t('suggestion.why')}</p>
          <p className="whitespace-pre-wrap">{suggestion.reason}</p>
        </div>
      ) : null}
      <div>
        <Button size="sm" aria-describedby={nameId} onClick={() => onView(suggestion.id)}>
          {t('suggestion.view')}
        </Button>
      </div>
    </article>
  )
}
