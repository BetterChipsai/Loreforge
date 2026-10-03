import { useQuery } from '@tanstack/react-query'
import { useEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'

import { type SearchHit, universesQuery } from '@/api/content'
import { useViewerScope } from '@/api/viewer'
import { kindModule } from '@/kinds/registry'
import { useKindText } from '@/kinds/text'
import { cn } from '@/lib/cn'

import { groupHits } from './query'
import { parseSnippet } from './snippet'

/** A snippet with its matched words highlighted: React text nodes and `<mark>` elements only. */
export function Snippet({ text }: { text: string }) {
  return (
    <>
      {parseSnippet(text).map((part, index) =>
        part.marked ? (
          <mark key={index} className="rounded-[2px] bg-verdigris/20 font-semibold text-ink">
            {part.text}
          </mark>
        ) : (
          <span key={index}>{part.text}</span>
        ),
      )}
    </>
  )
}

/**
 * The results as a grouped listbox: title matches, then text matches with their snippets. Focus
 * stays in the search box, which points at the active option (`aria-activedescendant`).
 */
export function SearchResults({
  id,
  hits,
  active,
  optionId,
  onHover,
  onPick,
}: {
  id: string
  hits: readonly SearchHit[]
  active: number
  optionId: (index: number) => string
  onHover: (index: number) => void
  onPick: (hit: SearchHit) => void
}) {
  const { t } = useTranslation('search')
  const groups = groupHits(hits)
  const scope = useViewerScope()
  const universes = useQuery(universesQuery(scope)).data ?? []
  // The universe only helps tell results apart when there is more than one.
  const universeName = (id: string) =>
    universes.length > 1 ? universes.find((universe) => universe.id === id)?.name : undefined
  const options = useRef<(HTMLButtonElement | null)[]>([])

  // Keep the active option in view as the arrow keys move through a long list.
  useEffect(() => {
    options.current[active]?.scrollIntoView?.({ block: 'nearest' })
  }, [active])

  const sections = [
    { key: 'titles', label: t('titles'), hits: groups.titles, offset: 0 },
    { key: 'text', label: t('inText'), hits: groups.text, offset: groups.titles.length },
  ].filter((section) => section.hits.length > 0)

  return (
    <div role="listbox" id={id} aria-label={t('resultsLabel')} className="flex flex-col gap-3">
      {sections.map((section) => (
        <div
          key={section.key}
          role="group"
          aria-labelledby={`${id}-${section.key}`}
          className="flex flex-col"
        >
          <div
            role="presentation"
            id={`${id}-${section.key}`}
            className="px-3 pb-1 text-sm font-medium text-muted"
          >
            {section.label}
          </div>
          {section.hits.map((hit, position) => {
            const index = section.offset + position
            return (
              <ResultOption
                key={hit.id}
                ref={(element) => {
                  options.current[index] = element
                }}
                id={optionId(index)}
                hit={hit}
                universe={universeName(hit.universeId)}
                selected={index === active}
                onHover={() => onHover(index)}
                onPick={() => onPick(hit)}
              />
            )
          })}
        </div>
      ))}
    </div>
  )
}

function ResultOption({
  ref,
  id,
  hit,
  universe,
  selected,
  onHover,
  onPick,
}: {
  ref: (element: HTMLButtonElement | null) => void
  id: string
  hit: SearchHit
  universe: string | undefined
  selected: boolean
  onHover: () => void
  onPick: () => void
}) {
  const text = useKindText()
  const Icon = kindModule(hit.kind).icon
  const detail = hit.snippet ?? hit.summary

  return (
    <button
      ref={ref}
      id={id}
      type="button"
      role="option"
      tabIndex={-1}
      aria-selected={selected}
      className={cn(
        'flex min-h-11 w-full items-start gap-3 border-l-2 border-transparent px-3 py-2 text-left',
        'aria-selected:border-verdigris aria-selected:bg-ink/8',
      )}
      // Keep focus in the search box; the click still opens the page.
      onMouseDown={(event) => event.preventDefault()}
      onMouseMove={selected ? undefined : onHover}
      onClick={onPick}
    >
      <Icon className="mt-0.5 size-4 shrink-0 text-muted" aria-hidden />
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="flex flex-wrap items-baseline gap-x-2">
          <span className="font-medium break-words">{hit.title}</span>
          <span className="text-xs text-muted">
            {text.kindName(hit.kind)}
            {universe ? ` · ${universe}` : null}
          </span>
        </span>
        {detail ? (
          <span className={cn('text-sm text-muted', hit.snippet ? 'line-clamp-2' : 'truncate')}>
            {hit.snippet ? <Snippet text={hit.snippet} /> : detail}
          </span>
        ) : null}
      </span>
    </button>
  )
}
