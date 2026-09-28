import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { ListFilter as FilterIcon } from 'lucide-react'
import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type ListPagesQuery, type PageListItem, pageListQuery } from '@/api/relations'
import { useViewerScope } from '@/api/viewer'
import { Button } from '@/components/ui/button'
import type { PageKind } from '@/kinds/meta'
import { useKindText } from '@/kinds/text'
import { cn } from '@/lib/cn'

import { filterFact, filterOptions, type ListFilter, sessionNumber, tagOptions } from './facts'
import { navLinkClass } from './styles'

function ItemLink({ item, onNavigate }: { item: PageListItem; onNavigate?: (() => void) | undefined }) {
  return (
    <Link
      to="/p/$pageId/{-$slug}"
      params={{ pageId: item.id, slug: item.slug }}
      className={navLinkClass}
      onClick={onNavigate}
    >
      <span className="truncate">{item.title}</span>
    </Link>
  )
}

/**
 * Characters with filters (SPEC §10): type, status and tag. The filters offer only values on the
 * characters the viewer sees, and the server matches them on the viewer's projection (ADR-079).
 */
export function CharacterList({
  universeId,
  onNavigate,
}: {
  universeId: string
  onNavigate?: (() => void) | undefined
}) {
  const { t } = useTranslation()
  const text = useKindText()
  const scope = useViewerScope()
  const kind: PageKind = 'character'
  const [showFilters, setShowFilters] = useState(false)
  const [filters, setFilters] = useState<{ type?: string; status?: string; tag?: string }>({})
  const active = Object.values(filters).some(Boolean)
  const all = useQuery(pageListQuery(scope, universeId, { kind }))
  const filtered = useQuery({
    ...pageListQuery(scope, universeId, { kind, ...filters } satisfies ListPagesQuery),
    enabled: active,
  })
  const items = active ? filtered.data : all.data
  const ids = { filters: useId() }

  const select = (filter: ListFilter | 'tag') => {
    const options =
      filter === 'tag'
        ? tagOptions(all.data ?? []).map((name) => ({ value: name, label: name }))
        : filterOptions(all.data ?? [], kind, filter).map((option) => ({
            value: option.value,
            label:
              option.optionKey === undefined
                ? option.value
                : text.option(kind, filterFact(kind, filter)?.field ?? '', option.optionKey),
          }))
    const current = filters[filter] ?? ''
    // A value that no visible character has any more stays selectable until it's cleared.
    if (current && !options.some((option) => option.value === current))
      options.unshift({ value: current, label: current })
    if (options.length === 0) return null
    const label = t(
      filter === 'tag' ? 'nav.filterTag' : filter === 'type' ? 'nav.filterType' : 'nav.filterStatus',
    )
    return (
      <label className="flex flex-col gap-1 text-xs text-muted">
        {label}
        <select
          className="h-8 rounded-sm border border-control-border bg-surface px-2 text-sm text-ink"
          value={current}
          onChange={(event) => setFilters({ ...filters, [filter]: event.target.value || undefined })}
        >
          <option value="">{t('nav.anyValue')}</option>
          {options.map((option) => (
            <option key={option.value} value={option.value}>
              {option.label}
            </option>
          ))}
        </select>
      </label>
    )
  }

  return (
    <div className="flex flex-col gap-1">
      {(all.data?.length ?? 0) > 1 || active ? (
        <div className="px-2">
          <Button
            variant="ghost"
            size="sm"
            className={cn('h-7 px-1.5 text-xs', active && 'font-medium')}
            aria-expanded={showFilters}
            aria-controls={ids.filters}
            onClick={() => setShowFilters(!showFilters)}
          >
            <FilterIcon aria-hidden />
            {active ? t('nav.filtersActive') : t('nav.filters')}
          </Button>
        </div>
      ) : null}
      {showFilters ? (
        <div id={ids.filters} className="flex flex-col gap-2 px-2 pb-2">
          {select('type')}
          {select('status')}
          {select('tag')}
          {active ? (
            <Button
              variant="ghost"
              size="sm"
              className="h-7 self-start text-xs"
              onClick={() => setFilters({})}
            >
              {t('nav.clearFilters')}
            </Button>
          ) : null}
        </div>
      ) : null}
      {items === undefined ? (
        <p className="px-2 text-sm text-muted">{t('common.loading')}</p>
      ) : items.length === 0 ? (
        <p className="px-2 text-sm text-muted">{active ? t('nav.noMatches') : t('nav.noCharacters')}</p>
      ) : (
        <ul className="flex flex-col">
          {items.map((item) => (
            <li key={item.id}>
              <ItemLink item={item} onNavigate={onNavigate} />
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}

/** Session logs by number (the server sorts them; numbers the viewer can't see sort last). */
export function SessionList({
  universeId,
  onNavigate,
}: {
  universeId: string
  onNavigate?: (() => void) | undefined
}) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const sessions = useQuery(pageListQuery(scope, universeId, { kind: 'sessionLog' }))
  if (sessions.isPending) return <p className="px-2 text-sm text-muted">{t('common.loading')}</p>
  const items = sessions.data ?? []
  if (items.length === 0) return <p className="px-2 text-sm text-muted">{t('nav.noSessions')}</p>
  return (
    <ul className="flex flex-col">
      {items.map((item) => {
        const number = sessionNumber(item)
        return (
          <li key={item.id}>
            <Link
              to="/p/$pageId/{-$slug}"
              params={{ pageId: item.id, slug: item.slug }}
              className={navLinkClass}
              onClick={onNavigate}
            >
              {number === undefined ? null : (
                <span className="w-7 shrink-0 text-right text-xs text-muted tabular-nums">{number}</span>
              )}
              <span className="truncate">{item.title}</span>
            </Link>
          </li>
        )
      })}
    </ul>
  )
}
