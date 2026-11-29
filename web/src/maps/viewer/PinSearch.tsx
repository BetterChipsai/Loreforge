import { MapPin, Search } from 'lucide-react'
import { type KeyboardEvent, useId, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'

import type { AreaView, PinView } from '@/api/maps'
import { cn } from '@/lib/cn'
import { type PlaceKind, type PlaceRef, refKey } from '@/maps/places'
import { AREA_SHAPE_ICONS } from '@/maps/pinStyle'

import { type Matches, searchParts } from './search'

/** One entry of the search: a pin or an area, with what the list shows of it. */
interface Entry {
  kind: PlaceKind
  id: string
  label: string
  floorId?: string | null
  ref: PlaceRef
}

const NO_MATCHES: Matches<Entry> = { items: [], total: 0 }
const NO_AREAS: readonly AreaView[] = []

/**
 * "Find a pin…" (SPEC §8): a combobox over the map's pins, and its areas when it has any
 * ("Find a pin or area…", ADR-135), by label, case- and accent-insensitive. The number of matches
 * is announced; choosing one hands it to `onChoose`, which shows it on the map. Searches every pin
 * and area the viewer has, also those on another floor or in a group that's off.
 */
export function PinSearch({
  pins,
  areas = NO_AREAS,
  floorNames,
  onChoose,
  className,
}: {
  pins: readonly PinView[]
  areas?: readonly AreaView[]
  /** Floor names by id, to tell apart places on different floors. */
  floorNames: ReadonlyMap<string, string>
  onChoose: (place: PlaceRef) => void
  className?: string
}) {
  const { t } = useTranslation('mapViewer')
  const { t: tm } = useTranslation('maps')
  const id = useId()
  const listId = `${id}-list`
  const optionId = (index: number) => `${id}-option-${index}`
  const [query, setQuery] = useState('')
  const [open, setOpen] = useState(false)
  const [active, setActive] = useState(0)
  // With areas, the copy and every option say which kind each match is.
  const mixed = areas.length > 0
  const entries = useMemo<Entry[]>(
    () => [
      ...pins.map((pin): Entry => ({
        kind: 'pin',
        id: pin.id,
        label: pin.label,
        floorId: pin.floorId,
        ref: { kind: 'pin', pin },
      })),
      ...areas.map((area): Entry => ({
        kind: 'area',
        id: area.id,
        label: area.label,
        floorId: area.floorId,
        ref: { kind: 'area', area },
      })),
    ],
    [pins, areas],
  )
  const typed = query.trim() !== ''
  const matches = useMemo(() => (typed ? searchParts(entries, query) : NO_MATCHES), [entries, query, typed])
  const shown = open && typed
  const expanded = shown && matches.items.length > 0
  const current = expanded ? Math.min(active, matches.items.length - 1) : -1

  const choose = (entry: Entry) => {
    setQuery(entry.label)
    setOpen(false)
    onChoose(entry.ref)
  }
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    const last = matches.items.length - 1
    switch (event.key) {
      case 'ArrowDown':
        event.preventDefault()
        if (!open) setOpen(true)
        else setActive(Math.min(current + 1, last))
        break
      case 'ArrowUp':
        event.preventDefault()
        if (!open) setOpen(true)
        else setActive(Math.max(current - 1, 0))
        break
      case 'Enter': {
        const entry = matches.items[current]
        if (expanded && entry) {
          event.preventDefault()
          choose(entry)
        }
        break
      }
      case 'Escape':
        if (shown) {
          event.preventDefault()
          setOpen(false)
        } else if (query) {
          event.preventDefault()
          setQuery('')
        }
        break
    }
  }

  return (
    <div className={cn('relative', className)}>
      <Search
        className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted"
        aria-hidden
      />
      <input
        type="text"
        role="combobox"
        aria-label={t(mixed ? 'search.labelAll' : 'search.label')}
        aria-expanded={expanded}
        aria-controls={expanded ? listId : undefined}
        aria-autocomplete="list"
        aria-activedescendant={current >= 0 ? optionId(current) : undefined}
        autoComplete="off"
        placeholder={t(mixed ? 'search.placeholderAll' : 'search.placeholder')}
        className="h-10 w-full rounded-sm border border-control-border bg-surface pr-3 pl-9 text-base text-ink placeholder:text-muted"
        value={query}
        onChange={(event) => {
          setQuery(event.target.value)
          setOpen(true)
          setActive(0)
        }}
        onFocus={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onKeyDown={onKeyDown}
      />
      <p role="status" className="sr-only">
        {typed ? t(mixed ? 'search.resultsAll' : 'search.results', { count: matches.total }) : ''}
      </p>
      {shown ? (
        <div className="absolute top-full right-0 left-0 z-50 mt-1 flex max-h-80 flex-col overflow-y-auto rounded-md border border-line bg-surface p-1 text-sm text-ink shadow-popover">
          {matches.items.length === 0 ? (
            <p className="px-2 py-1.5 text-muted">
              {t(mixed ? 'search.noneAll' : 'search.none', { query: query.trim() })}
            </p>
          ) : (
            <div
              role="listbox"
              id={listId}
              aria-label={t(mixed ? 'search.labelAll' : 'search.label')}
              className="flex flex-col"
            >
              {matches.items.map((entry, index) => (
                <button
                  key={refKey(entry.ref)}
                  id={optionId(index)}
                  type="button"
                  role="option"
                  tabIndex={-1}
                  aria-selected={index === current}
                  className={cn(
                    'flex min-h-8 items-baseline justify-between gap-3 rounded-sm px-2 py-1.5 text-left',
                    index === current ? 'bg-ink/8' : 'hover:bg-ink/6',
                  )}
                  // Keep focus in the input, so the list stays open until the click lands.
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => choose(entry)}
                >
                  <span className="flex min-w-0 items-center gap-2">
                    {mixed ? <KindIcon entry={entry} label={tm(`places.${entry.kind}`)} /> : null}
                    <span className="min-w-0 truncate">{entry.label}</span>
                  </span>
                  {entry.floorId && floorNames.has(entry.floorId) ? (
                    <>
                      {' '}
                      <span className="shrink-0 text-xs text-muted">{floorNames.get(entry.floorId)}</span>
                    </>
                  ) : null}
                </button>
              ))}
            </div>
          )}
          {matches.total > matches.items.length ? (
            <p className="border-t border-line px-2 py-1.5 text-xs text-muted">
              {t('search.more', { shown: matches.items.length })}
            </p>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}

/** A match's kind: a pin, or the shape of an area, with its name for screen readers. */
function KindIcon({ entry, label }: { entry: Entry; label: string }) {
  const Icon = entry.ref.kind === 'area' ? AREA_SHAPE_ICONS[entry.ref.area.shape.kind] : MapPin
  return (
    <>
      <Icon aria-hidden className="size-4 shrink-0 text-muted" />
      <span className="sr-only">{label}</span>{' '}
    </>
  )
}
