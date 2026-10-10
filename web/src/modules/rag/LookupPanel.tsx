import { useQuery } from '@tanstack/react-query'
import { Search, SearchX } from 'lucide-react'
import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'

import { type RagCandidate, ragEntityQuery, type RagLookup, ragLookupQuery } from './api/client'
import { EntityCard } from './EntityCard'
import { useRagErrorMessage } from './errors'
import { formatCr } from './format'

/** What the Look up tab shows: the answer to a query, or one entry (from a suggestion). */
export type LookupTarget = { kind: 'query'; q: string } | { kind: 'entity'; id: string }

/** The longest lookup the server takes. */
export const MAX_QUERY = 200

/** Look up: a name or a name and a field, answered from the books without the language model. */
export function LookupPanel({
  ready,
  target,
  onTarget,
}: {
  ready: boolean
  target: LookupTarget | null
  onTarget: (target: LookupTarget) => void
}) {
  const { t } = useTranslation('rag')
  const headingId = useId()
  const [draft, setDraft] = useState(target?.kind === 'query' ? target.q : '')
  // A lookup started elsewhere (a candidate, an entry) shows its query in the box.
  const [shown, setShown] = useState(target)
  if (target !== shown) {
    setShown(target)
    if (target?.kind === 'query') setDraft(target.q)
  }

  const q = draft.trim()
  return (
    <section aria-labelledby={headingId} className="flex flex-col gap-4">
      <h2 id={headingId} className="font-serif text-xl font-semibold">
        {t('lookup.title')}
      </h2>
      <form
        className="flex flex-col gap-2"
        onSubmit={(event) => {
          event.preventDefault()
          if (ready && q) onTarget({ kind: 'query', q })
        }}
      >
        <Field label={t('lookup.query')} hint={ready ? t('lookup.hint') : t('notReady')}>
          <Input
            type="search"
            value={draft}
            maxLength={MAX_QUERY}
            disabled={!ready}
            autoComplete="off"
            onChange={(event) => setDraft(event.target.value)}
          />
        </Field>
        <div>
          <Button type="submit" variant="primary" disabled={!ready || !q}>
            <Search aria-hidden />
            {t('lookup.submit')}
          </Button>
        </div>
      </form>
      {target?.kind === 'query' ? (
        <LookupResult q={target.q} enabled={ready} onTarget={onTarget} />
      ) : target?.kind === 'entity' ? (
        <EntityResult id={target.id} enabled={ready} />
      ) : (
        <p className="text-sm text-muted">{t('lookup.empty')}</p>
      )}
    </section>
  )
}

function Pending() {
  const { t } = useTranslation('rag')
  return (
    <p role="status" className="text-sm text-muted">
      {t('lookup.searching')}
    </p>
  )
}

function LookupResult({
  q,
  enabled,
  onTarget,
}: {
  q: string
  enabled: boolean
  onTarget: (target: LookupTarget) => void
}) {
  const scope = useViewerScope()
  const toMessage = useRagErrorMessage()
  const lookup = useQuery({ ...ragLookupQuery(scope, q), enabled })
  if (lookup.isError) return <Alert tone="error">{toMessage(lookup.error)}</Alert>
  if (!lookup.data) return lookup.isFetching ? <Pending /> : null
  return <LookupAnswer lookup={lookup.data} onTarget={onTarget} />
}

function EntityResult({ id, enabled }: { id: string; enabled: boolean }) {
  const scope = useViewerScope()
  const toMessage = useRagErrorMessage()
  const entity = useQuery({ ...ragEntityQuery(scope, id), enabled })
  if (entity.isError) return <Alert tone="error">{toMessage(entity.error)}</Alert>
  if (!entity.data) return entity.isFetching ? <Pending /> : null
  return <EntityCard entity={entity.data.entity} text={entity.data.text} citation={entity.data.citation} />
}

/** One answer of the lookup, by its kind. */
export function LookupAnswer({
  lookup,
  onTarget,
}: {
  lookup: RagLookup
  onTarget: (target: LookupTarget) => void
}) {
  const { t } = useTranslation('rag')
  const pick = (candidate: RagCandidate) => onTarget({ kind: 'query', q: candidate.name })

  switch (lookup.kind) {
    case 'statblock':
      return lookup.entity ? (
        <EntityCard
          entity={lookup.entity}
          text={lookup.text}
          citation={lookup.citation}
          resolvedFrom={lookup.resolvedFrom}
          stage={lookup.stage}
        />
      ) : (
        <Plain lookup={lookup} />
      )
    case 'field':
    case 'faceted':
      return (
        <div className="flex flex-col gap-2">
          <Plain lookup={lookup} />
          {lookup.entity ? (
            <p className="flex flex-wrap items-baseline gap-x-2 text-sm">
              <span>{t('entry.fromEntry', { name: lookup.entity.name })}</span>
              <button
                type="button"
                className="text-verdigris underline underline-offset-4"
                onClick={() => lookup.entity && onTarget({ kind: 'entity', id: lookup.entity.id })}
              >
                {t('entry.showEntry')}
              </button>
            </p>
          ) : null}
        </div>
      )
    case 'disambiguation':
      return (
        <div className="flex flex-col gap-3">
          <p className="whitespace-pre-wrap">{lookup.text}</p>
          <Candidates title={t('lookup.didYouMean')} candidates={lookup.candidates} onPick={pick} />
        </div>
      )
    case 'notFound':
      return (
        <div className="flex flex-col gap-3">
          <div className="flex flex-col gap-1 rounded-sm border border-line-strong px-3 py-2">
            <p className="flex items-center gap-1.5 text-sm font-medium">
              <SearchX className="size-4 shrink-0 text-muted" aria-hidden />
              {t('chat.notInLibrary')}
            </p>
            <p className="whitespace-pre-wrap text-muted">{lookup.text}</p>
          </div>
          {lookup.candidates.length > 0 ? (
            <Candidates title={t('lookup.nearest')} candidates={lookup.candidates} onPick={pick} />
          ) : null}
        </div>
      )
    case 'unknown':
      return <Plain lookup={lookup} />
  }
}

function Plain({ lookup }: { lookup: RagLookup }) {
  return (
    <div className="flex flex-col gap-1">
      <p className="whitespace-pre-wrap">{lookup.text}</p>
      {lookup.citation ? <p className="font-mono text-xs text-muted">{lookup.citation}</p> : null}
    </div>
  )
}

function Candidates({
  title,
  candidates,
  onPick,
}: {
  title: string
  candidates: readonly RagCandidate[]
  onPick: (candidate: RagCandidate) => void
}) {
  const { t } = useTranslation('rag')
  const id = useId()
  return (
    <div className="flex flex-col gap-1">
      <h3 id={id} className="text-sm font-medium">
        {title}
      </h3>
      <ul aria-labelledby={id} className="flex flex-col divide-y divide-line border-y border-line">
        {candidates.map((candidate, index) => (
          <li key={`${candidate.id}-${index}`}>
            <button
              type="button"
              className="flex w-full flex-wrap items-baseline gap-x-2 px-2 py-2 text-left hover:bg-ink/6"
              onClick={() => onPick(candidate)}
            >
              <span className="font-medium">{candidate.name}</span>
              {candidate.cr != null ? (
                <span className="text-sm text-muted">{t('entry.cr', { cr: formatCr(candidate.cr) })}</span>
              ) : null}
              <span className="font-mono text-xs text-muted">{candidate.citation}</span>
            </button>
          </li>
        ))}
      </ul>
    </div>
  )
}
