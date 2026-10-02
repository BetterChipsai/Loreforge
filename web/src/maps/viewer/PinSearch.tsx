import { Search } from 'lucide-react'
import { type KeyboardEvent, useId, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'

import type { PinView } from '@/api/maps'
import { cn } from '@/lib/cn'

import { searchPins } from './search'

/**
 * "Find a pin…" (SPEC §8): a combobox over the map's pins by label, case- and accent-insensitive.
 * The number of matches is announced; choosing one hands it to `onChoose`, which shows it on the
 * map. Searches every pin the viewer has, also those on another floor or in a group that's off.
 */
export function PinSearch({
  pins,
  floorNames,
  onChoose,
  className,
}: {
  pins: readonly PinView[]
  /** Floor names by id, to tell apart pins on different floors. */
  floorNames: ReadonlyMap<string, string>
  onChoose: (pin: PinView) => void
  className?: string
}) {
  const { t } = useTranslation('mapViewer')
  const id = useId()
  const listId = `${id}-list`
  const optionId = (index: number) => `${id}-option-${index}`
  const [query, setQuery] = useState('')
  const [open, setOpen] = useState(false)
  const [active, setActive] = useState(0)
  const typed = query.trim() !== ''
  const matches = useMemo(
    () => (typed ? searchPins(pins, query) : { pins: [], total: 0 }),
    [pins, query, typed],
  )
  const shown = open && typed
  const expanded = shown && matches.pins.length > 0
  const current = expanded ? Math.min(active, matches.pins.length - 1) : -1

  const choose = (pin: PinView) => {
    setQuery(pin.label)
    setOpen(false)
    onChoose(pin)
  }
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    const last = matches.pins.length - 1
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
        const pin = matches.pins[current]
        if (expanded && pin) {
          event.preventDefault()
          choose(pin)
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
        aria-label={t('search.label')}
        aria-expanded={expanded}
        aria-controls={expanded ? listId : undefined}
        aria-autocomplete="list"
        aria-activedescendant={current >= 0 ? optionId(current) : undefined}
        autoComplete="off"
        placeholder={t('search.placeholder')}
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
        {typed ? t('search.results', { count: matches.total }) : ''}
      </p>
      {shown ? (
        <div className="absolute top-full right-0 left-0 z-50 mt-1 flex max-h-80 flex-col overflow-y-auto rounded-md border border-line bg-surface p-1 text-sm text-ink shadow-popover">
          {matches.pins.length === 0 ? (
            <p className="px-2 py-1.5 text-muted">{t('search.none', { query: query.trim() })}</p>
          ) : (
            <div role="listbox" id={listId} aria-label={t('search.label')} className="flex flex-col">
              {matches.pins.map((pin, index) => (
                <button
                  key={pin.id}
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
                  onClick={() => choose(pin)}
                >
                  <span className="min-w-0 truncate">{pin.label}</span>
                  {pin.floorId && floorNames.has(pin.floorId) ? (
                    <>
                      {' '}
                      <span className="shrink-0 text-xs text-muted">{floorNames.get(pin.floorId)}</span>
                    </>
                  ) : null}
                </button>
              ))}
            </div>
          )}
          {matches.total > matches.pins.length ? (
            <p className="border-t border-line px-2 py-1.5 text-xs text-muted">
              {t('search.more', { shown: matches.pins.length })}
            </p>
          ) : null}
        </div>
      ) : null}
    </div>
  )
}
