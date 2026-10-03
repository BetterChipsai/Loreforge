import { useQuery } from '@tanstack/react-query'
import { Search, X } from 'lucide-react'
import { Dialog } from 'radix-ui'
import { type RefObject, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type SearchHit, universesQuery } from '@/api/content'
import { useViewerScope } from '@/api/viewer'
import { Button } from '@/components/ui/button'
import { ALL_KINDS, type PageKind } from '@/kinds/meta'
import { useKindText } from '@/kinds/text'

import {
  fullSearchQuery,
  NO_FILTERS,
  previews,
  SEARCH_DELAY_MS,
  type SearchFilters,
  useDebouncedValue,
} from './query'
import { SearchResults } from './SearchResults'

const selectClass = 'h-9 min-w-0 rounded-sm border border-control-border bg-surface px-2 text-sm text-ink'

/**
 * The palette's contents: the search box (a combobox over the results), the kind and universe
 * filters, and the results, an empty state or a "no results" state. Results come from the
 * server's viewer-filtered search for the current viewer (or the player a DM is viewing as).
 */
export function SearchPanel({
  inputRef,
  onPick,
}: {
  inputRef: RefObject<HTMLInputElement | null>
  onPick: (hit: SearchHit) => void
}) {
  const { t } = useTranslation('search')
  const { t: tc } = useTranslation()
  const text = useKindText()
  const scope = useViewerScope()
  const universes = useQuery(universesQuery(scope)).data ?? []
  const ids = {
    listbox: useId(),
    hint: useId(),
    kind: useId(),
    universe: useId(),
    option: useId(),
  }

  const [input, setInput] = useState('')
  const [filters, setFilters] = useState<SearchFilters>(NO_FILTERS)
  const typed = input.trim()
  const term = useDebouncedValue(typed, SEARCH_DELAY_MS)
  const search = useQuery(fullSearchQuery(scope, term, filters))
  // An empty box shows the empty state. While typing settles, the list for the last term stays
  // only if that term previews what is typed now, never the answer to another word.
  const hits: readonly SearchHit[] = previews(term, typed) ? (search.data ?? []) : []

  // Start from the top whenever new results arrive (derived during render).
  const [active, setActive] = useState(0)
  const [shownFor, setShownFor] = useState(search.data)
  if (shownFor !== search.data) {
    setShownFor(search.data)
    setActive(0)
  }
  const current = hits.length ? Math.min(active, hits.length - 1) : -1
  const optionId = (index: number) => `${ids.option}-${index}`

  const filtered = filters.kind !== null || filters.universe !== null
  const noResults = filtered ? t('noResultsFiltered', { query: term }) : t('noResults', { query: term })
  const waiting = term !== typed || search.isPending || (search.isPlaceholderData && search.isFetching)
  const state: 'idle' | 'results' | 'error' | 'waiting' | 'none' = !typed
    ? 'idle'
    : hits.length
      ? 'results'
      : search.isError
        ? 'error'
        : waiting
          ? 'waiting'
          : 'none'

  const announcement =
    state === 'results' && !waiting
      ? t('results', { count: hits.length })
      : state === 'none'
        ? noResults
        : state === 'error'
          ? t('failed')
          : ''

  function move(step: number) {
    if (!hits.length) return
    setActive((current + step + hits.length) % hits.length)
  }

  function setFilter(next: Partial<SearchFilters>) {
    setFilters((old) => ({ ...old, ...next }))
    setActive(0)
  }

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex items-center gap-2 border-b border-line py-2 pr-2 pl-4">
        <Search className="size-5 shrink-0 text-muted" aria-hidden />
        <input
          ref={inputRef}
          type="text"
          role="combobox"
          aria-label={t('inputLabel')}
          aria-describedby={ids.hint}
          aria-autocomplete="list"
          aria-expanded={state === 'results'}
          aria-controls={state === 'results' ? ids.listbox : undefined}
          aria-activedescendant={state === 'results' && current >= 0 ? optionId(current) : undefined}
          autoComplete="off"
          autoCorrect="off"
          spellCheck={false}
          enterKeyHint="go"
          placeholder={t('placeholder')}
          value={input}
          className="h-10 min-w-0 flex-1 rounded-sm bg-transparent px-1 text-base text-ink placeholder:text-muted"
          onChange={(event) => {
            setInput(event.target.value)
            setActive(0)
          }}
          onKeyDown={(event) => {
            if (event.nativeEvent.isComposing) return
            if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
              event.preventDefault()
              move(event.key === 'ArrowDown' ? 1 : -1)
            } else if (event.key === 'Enter') {
              // Until the answer for what is typed arrives, the list may still be an earlier one.
              const hit = waiting ? undefined : hits[current]
              if (hit) {
                event.preventDefault()
                onPick(hit)
              }
            }
          }}
        />
        <Dialog.Close asChild>
          <Button variant="ghost" size="icon" aria-label={tc('common.close')}>
            <X aria-hidden />
          </Button>
        </Dialog.Close>
      </div>

      <div
        role="group"
        aria-label={t('filters')}
        className="flex flex-wrap items-center gap-x-4 gap-y-2 border-b border-line px-4 py-2"
      >
        <div className="flex items-center gap-2">
          <label htmlFor={ids.kind} className="text-sm text-muted">
            {t('kind')}
          </label>
          <select
            id={ids.kind}
            className={selectClass}
            value={filters.kind ?? ''}
            onChange={(event) => setFilter({ kind: (event.target.value || null) as PageKind | null })}
          >
            <option value="">{t('anyKind')}</option>
            {ALL_KINDS.map((kind) => (
              <option key={kind} value={kind}>
                {text.kindPlural(kind)}
              </option>
            ))}
          </select>
        </div>
        {universes.length > 1 ? (
          <div className="flex items-center gap-2">
            <label htmlFor={ids.universe} className="text-sm text-muted">
              {t('universe')}
            </label>
            <select
              id={ids.universe}
              className={selectClass}
              value={filters.universe ?? ''}
              onChange={(event) => setFilter({ universe: event.target.value || null })}
            >
              <option value="">{t('anyUniverse')}</option>
              {universes.map((universe) => (
                <option key={universe.id} value={universe.id}>
                  {universe.name}
                </option>
              ))}
            </select>
          </div>
        ) : null}
      </div>

      <p role="status" className="sr-only">
        {announcement}
      </p>
      <p id={ids.hint} className="sr-only">
        {t('hint')}
      </p>

      <div className="min-h-0 flex-1 overflow-y-auto py-2 sm:max-h-[min(28rem,60dvh)]">
        {state === 'results' ? (
          <SearchResults
            id={ids.listbox}
            hits={hits}
            active={current}
            optionId={optionId}
            onHover={setActive}
            onPick={onPick}
          />
        ) : state === 'idle' ? (
          <p className="px-4 py-6 text-center text-sm text-muted">{t('empty')}</p>
        ) : state === 'waiting' ? (
          <p className="px-4 py-6 text-center text-sm text-muted">{t('searching')}</p>
        ) : state === 'error' ? (
          <div className="flex flex-col items-center gap-3 px-4 py-6 text-center text-sm">
            <p>{t('failed')}</p>
            <Button
              size="sm"
              onClick={(event) => {
                const button = event.currentTarget
                void search.refetch().then((result) => {
                  // The answer replaces this button: unless the reader moved on, go back to the box.
                  if (!result.isError && document.activeElement === button) inputRef.current?.focus()
                })
              }}
            >
              {t('retry')}
            </Button>
          </div>
        ) : (
          <div className="flex flex-col items-center gap-3 px-4 py-6 text-center text-sm">
            <p>{noResults}</p>
            {filtered ? (
              <Button
                size="sm"
                onClick={() => {
                  setFilter(NO_FILTERS)
                  // The results replace this button; carry on in the search box.
                  inputRef.current?.focus()
                }}
              >
                {t('clearFilters')}
              </Button>
            ) : null}
          </div>
        )}
      </div>

      <div
        aria-hidden
        className="hidden flex-wrap items-center gap-x-4 gap-y-1 border-t border-line px-4 py-2 text-xs text-muted sm:flex"
      >
        <span>
          <Key>↑</Key> <Key>↓</Key> {t('keys.move')}
        </span>
        <span>
          <Key>{t('keys.enter')}</Key> {t('keys.open')}
        </span>
        <span>
          <Key>{t('keys.esc')}</Key> {t('keys.close')}
        </span>
      </div>
    </div>
  )
}

function Key({ children }: { children: string }) {
  return <kbd className="rounded-sm border border-line px-1 font-sans text-ink">{children}</kbd>
}
