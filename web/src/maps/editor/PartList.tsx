import { Lock } from 'lucide-react'
import { type ReactNode, type RefObject, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import type { AreaView, PinGroupView, PinView } from '@/api/maps'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { cn } from '@/lib/cn'
import { AREA_SHAPE_ICONS, PIN_ICONS, pinLook } from '@/maps/pinStyle'
import { type PlaceKey, placeKey, type PlaceRef } from '@/maps/places'

import { isSealed, matchParts } from './editorModel'
import type { PlaceSelection } from './selection'

/**
 * The pins and areas on the floor being edited, by label, in two lists: the keyboard's way to open
 * one and to select several (each row has a checkbox, and pins and areas can be selected together),
 * and a way to find one by name.
 */
export function PartList({
  pins,
  areas,
  groups,
  floorName,
  selection,
  headingRef,
  onOpen,
  onCheck,
  onSelectAll,
}: {
  pins: PinView[]
  areas: AreaView[]
  groups: PinGroupView[]
  floorName: string
  selection: PlaceSelection
  /** Focus lands here when the panel of a pin or an area closes. */
  headingRef: RefObject<HTMLHeadingElement | null>
  onOpen: (place: PlaceRef) => void
  onCheck: (key: PlaceKey, checked: boolean) => void
  onSelectAll: (keys: PlaceKey[]) => void
}) {
  const { t } = useTranslation('mapEditor')
  const ids = { heading: useId(), find: useId(), pins: useId(), areas: useId() }
  const [query, setQuery] = useState('')
  const shownPins = matchParts(pins, query)
  const shownAreas = matchParts(areas, query)
  const shownKeys = [
    ...shownPins.map((pin) => placeKey('pin', pin.id)),
    ...shownAreas.map((area) => placeKey('area', area.id)),
  ]
  const allChecked = shownKeys.length > 0 && shownKeys.every((key) => selection.ids.has(key))
  const groupOf = (part: PinView | AreaView) => groups.find((group) => group.id === part.groupId)

  const row = (
    key: PlaceKey,
    part: PinView | AreaView,
    icon: ReactNode,
    sealedText: string,
    open: () => void,
  ) => {
    const checked = selection.ids.has(key)
    const group = groupOf(part)
    return (
      <li
        key={key}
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
            aria-label={t('pins.select', { label: part.label })}
            onChange={(event) => onCheck(key, event.target.checked)}
          />
        </span>
        {/* Named by the label alone; the group and the seal are read after it. */}
        <button
          type="button"
          className="flex min-h-8 min-w-0 items-center gap-2 rounded-sm px-1.5 text-left text-sm hover:bg-ink/6"
          onClick={open}
        >
          {icon}
          <span className="min-w-0 truncate">{part.label}</span>
        </button>
        {group ? <span className="shrink-0 truncate text-xs text-muted">{group.name}</span> : null}
        {isSealed(part) ? (
          <span className="ml-auto flex shrink-0 items-center pr-1.5 text-wax">
            <Lock className="size-3.5" aria-hidden />
            <span className="sr-only">{sealedText}</span>
          </span>
        ) : null}
      </li>
    )
  }

  return (
    <section aria-labelledby={ids.heading} className="flex flex-col gap-3">
      <h2 ref={headingRef} id={ids.heading} tabIndex={-1} className="font-serif text-lg font-semibold">
        {t('places.heading', { floor: floorName })}
      </h2>
      {pins.length === 0 && areas.length === 0 ? (
        <p className="text-sm text-muted">{t('places.empty')}</p>
      ) : (
        <>
          <div className="flex flex-col gap-1.5">
            <label htmlFor={ids.find} className="text-sm font-medium">
              {t('places.find')}
            </label>
            <Input
              id={ids.find}
              type="search"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
            />
          </div>
          {shownKeys.length === 0 ? (
            <p className="text-sm text-muted">{t('places.noMatch', { query: query.trim() })}</p>
          ) : (
            <>
              <div>
                <Button variant="ghost" size="sm" onClick={() => onSelectAll(allChecked ? [] : shownKeys)}>
                  {allChecked ? t('pins.selectNone') : t('pins.selectAll')}
                </Button>
              </div>
              {shownPins.length > 0 ? (
                <section aria-labelledby={ids.pins} className="flex flex-col gap-1">
                  <h3 id={ids.pins} className="text-sm font-medium text-muted">
                    {t('places.pins')}
                  </h3>
                  <ul className="flex flex-col">
                    {shownPins.map((pin) => {
                      const Icon = PIN_ICONS[pinLook(pin, groupOf(pin)).icon]
                      return row(
                        placeKey('pin', pin.id),
                        pin,
                        <Icon className="size-4 shrink-0 text-muted" aria-hidden />,
                        t('pins.sealed'),
                        () => onOpen({ kind: 'pin', pin }),
                      )
                    })}
                  </ul>
                </section>
              ) : null}
              {shownAreas.length > 0 ? (
                <section aria-labelledby={ids.areas} className="flex flex-col gap-1">
                  <h3 id={ids.areas} className="text-sm font-medium text-muted">
                    {t('places.areas')}
                  </h3>
                  <ul className="flex flex-col">
                    {shownAreas.map((area) => {
                      const Icon = AREA_SHAPE_ICONS[area.shape.kind]
                      return row(
                        placeKey('area', area.id),
                        area,
                        <Icon className="size-4 shrink-0 text-muted" aria-hidden />,
                        t('areas.sealed'),
                        () => onOpen({ kind: 'area', area }),
                      )
                    })}
                  </ul>
                </section>
              ) : null}
            </>
          )}
        </>
      )}
    </section>
  )
}
