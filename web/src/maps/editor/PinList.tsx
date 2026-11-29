import { Lock } from 'lucide-react'
import { type RefObject, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import type { PinGroupView, PinView } from '@/api/maps'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { cn } from '@/lib/cn'
import { PIN_ICONS, pinLook } from '@/maps/pinStyle'
import { placeKey } from '@/maps/places'

import { isSealed, matchParts } from './editorModel'
import type { PlaceSelection } from './selection'

/**
 * The pins on the floor being edited, by label: the keyboard's way to open a pin and to select
 * several (each row has a checkbox), and a way to find one by name.
 */
export function PinList({
  pins,
  groups,
  floorName,
  selection,
  headingRef,
  onOpen,
  onCheck,
  onSelectAll,
}: {
  pins: PinView[]
  groups: PinGroupView[]
  floorName: string
  selection: PlaceSelection
  /** Focus lands here when the panel of a pin closes. */
  headingRef: RefObject<HTMLHeadingElement | null>
  onOpen: (pin: PinView) => void
  onCheck: (pin: PinView, checked: boolean) => void
  onSelectAll: (pins: PinView[]) => void
}) {
  const { t } = useTranslation('mapEditor')
  const ids = { heading: useId(), find: useId() }
  const [query, setQuery] = useState('')
  const shown = matchParts(pins, query)
  const isChecked = (pin: PinView) => selection.ids.has(placeKey('pin', pin.id))
  const allChecked = shown.length > 0 && shown.every(isChecked)
  const groupOf = (pin: PinView) => groups.find((group) => group.id === pin.groupId)

  return (
    <section aria-labelledby={ids.heading} className="flex flex-col gap-3">
      <h2 ref={headingRef} id={ids.heading} tabIndex={-1} className="font-serif text-lg font-semibold">
        {t('pins.heading', { floor: floorName })}
      </h2>
      {pins.length === 0 ? (
        <p className="text-sm text-muted">{t('pins.empty')}</p>
      ) : (
        <>
          <div className="flex flex-col gap-1.5">
            <label htmlFor={ids.find} className="text-sm font-medium">
              {t('pins.find')}
            </label>
            <Input
              id={ids.find}
              type="search"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
          </div>
          {shown.length === 0 ? (
            <p className="text-sm text-muted">{t('pins.noMatch', { query: query.trim() })}</p>
          ) : (
            <>
              <div>
                <Button variant="ghost" size="sm" onClick={() => onSelectAll(allChecked ? [] : shown)}>
                  {allChecked ? t('pins.selectNone') : t('pins.selectAll')}
                </Button>
              </div>
              <ul className="flex flex-col">
                {shown.map((pin) => {
                  const group = groupOf(pin)
                  const Icon = PIN_ICONS[pinLook(pin, group).icon]
                  const checked = isChecked(pin)
                  return (
                    <li
                      key={pin.id}
                      className={cn(
                        'flex items-center gap-2 border-b border-line py-0.5 last:border-b-0',
                        checked && 'bg-ink/6',
                      )}
                    >
                      <span className="flex size-8 shrink-0 items-center justify-center">
                        <input
                          type="checkbox"
                          className="size-4 accent-[var(--verdigris)]"
                          checked={checked}
                          aria-label={t('pins.select', { label: pin.label })}
                          onChange={(event) => onCheck(pin, event.target.checked)}
                        />
                      </span>
                      {/* Named by the label alone; the group and the seal are read after it. */}
                      <button
                        type="button"
                        className="flex min-h-8 min-w-0 items-center gap-2 rounded-sm px-1.5 text-left text-sm hover:bg-ink/6"
                        onClick={() => onOpen(pin)}
                      >
                        <Icon className="size-4 shrink-0 text-muted" aria-hidden />
                        <span className="min-w-0 truncate">{pin.label}</span>
                      </button>
                      {group ? (
                        <span className="shrink-0 truncate text-xs text-muted">{group.name}</span>
                      ) : null}
                      {isSealed(pin) ? (
                        <span className="ml-auto flex shrink-0 items-center pr-1.5 text-wax">
                          <Lock className="size-3.5" aria-hidden />
                          <span className="sr-only">{t('pins.sealed')}</span>
                        </span>
                      ) : null}
                    </li>
                  )
                })}
              </ul>
            </>
          )}
        </>
      )}
    </section>
  )
}
