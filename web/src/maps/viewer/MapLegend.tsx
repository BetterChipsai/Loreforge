import '@/maps/maps.css'
import './viewer.css'

import { Lock } from 'lucide-react'
import { type ReactNode, useId } from 'react'
import { useTranslation } from 'react-i18next'

import type { LayerView, MapView, PinGroupView } from '@/api/maps'
import { RichText, type RichTextContext } from '@/components/RichText'
import { cn } from '@/lib/cn'
import { PIN_ICONS, pinColorClass } from '@/maps/pinStyle'

import { floorsOf, hasDescription, type LegendState, overlaysOf } from './legend'

/**
 * The map's legend (SPEC §8, DESIGN.md "Map view"): floors as a radio group (the base image, then
 * each floor), overlays and groups (of pins and areas) as checkboxes, then the map's description
 * and scale. A layer without an image can't be shown and says so. DMs see a lock on layers and
 * groups that not every player can see.
 */
export function MapLegend({
  map,
  legend,
  isDm,
  context,
  onFloor,
  onOverlay,
  onGroup,
}: {
  map: MapView
  legend: LegendState
  isDm: boolean
  /** For the description: mention previews, and for DMs the seal on secret blocks. */
  context: RichTextContext
  onFloor: (floorId: string | null) => void
  onOverlay: (id: string, on: boolean) => void
  onGroup: (id: string, on: boolean) => void
}) {
  const { t, i18n } = useTranslation('mapViewer')
  const { t: tm } = useTranslation('maps')
  const name = useId()
  const floors = floorsOf(map)
  const overlays = overlaysOf(map)
  const groups = map.groups ?? []
  const sealed = (part: LayerView | PinGroupView) =>
    isDm && Boolean(part.dm) && part.dm?.effectiveAudience.kind !== 'allPlayers'
  const scale = map.scale
  const about = hasDescription(map) || Boolean(scale)

  return (
    <div className="flex flex-col gap-6">
      {floors.length ? (
        <fieldset>
          <legend className="text-sm font-medium text-muted">{t('legend.floors')}</legend>
          <div className="mt-1.5 flex flex-col">
            <Choice
              type="radio"
              name={name}
              checked={legend.floorId === null}
              onChange={() => onFloor(null)}
              label={map.baseLabel || tm('baseLabel')}
            />
            {floors.map((floor) => (
              <Choice
                key={floor.id}
                type="radio"
                name={name}
                checked={legend.floorId === floor.id}
                disabled={!floor.image}
                onChange={() => onFloor(floor.id)}
                label={floor.name}
                note={floor.image ? undefined : t('legend.unavailable')}
                sealed={sealed(floor)}
              />
            ))}
          </div>
        </fieldset>
      ) : null}
      {overlays.length ? (
        <fieldset>
          <legend className="text-sm font-medium text-muted">{t('legend.overlays')}</legend>
          <div className="mt-1.5 flex flex-col">
            {overlays.map((overlay) => (
              <Choice
                key={overlay.id}
                type="checkbox"
                checked={Boolean(overlay.image) && legend.overlayIds.has(overlay.id)}
                disabled={!overlay.image}
                onChange={(on) => onOverlay(overlay.id, on)}
                label={overlay.name}
                note={overlay.image ? undefined : t('legend.unavailable')}
                sealed={sealed(overlay)}
              />
            ))}
          </div>
        </fieldset>
      ) : null}
      {groups.length ? (
        <fieldset>
          <legend className="text-sm font-medium text-muted">{t('legend.groups')}</legend>
          <div className="mt-1.5 flex flex-col">
            {groups.map((group) => {
              const Icon = PIN_ICONS[group.icon]
              return (
                <Choice
                  key={group.id}
                  type="checkbox"
                  checked={legend.groupIds.has(group.id)}
                  onChange={(on) => onGroup(group.id, on)}
                  label={group.name}
                  swatch={
                    <span className={cn('lf-legend-swatch', pinColorClass(group.color))}>
                      <Icon className="size-3.5" aria-hidden />
                    </span>
                  }
                  sealed={sealed(group)}
                />
              )
            })}
          </div>
        </fieldset>
      ) : null}
      {about ? (
        <section className="flex flex-col gap-3 border-t border-line pt-4">
          <h3 className="text-sm font-medium text-muted">{t('legend.about')}</h3>
          <RichText doc={map.description} context={context} />
          {scale ? (
            <p className="text-sm">
              <span className="text-muted">{t('legend.scale')}: </span>
              {t('legend.scaleValue', {
                distance: new Intl.NumberFormat(i18n.language, { maximumSignificantDigits: 4 }).format(
                  scale.distance,
                ),
                unit: scale.unit,
              })}
            </p>
          ) : null}
        </section>
      ) : null}
    </div>
  )
}

function Choice({
  type,
  name,
  checked,
  disabled = false,
  onChange,
  label,
  note,
  swatch,
  sealed = false,
}: {
  type: 'radio' | 'checkbox'
  name?: string
  checked: boolean
  disabled?: boolean
  onChange: (checked: boolean) => void
  label: string
  /** Why the choice is unavailable. */
  note?: string | undefined
  swatch?: ReactNode
  sealed?: boolean
}) {
  const { t } = useTranslation('mapViewer')
  return (
    <label
      className={cn(
        'flex min-h-8 items-center gap-2.5 rounded-sm px-1 text-sm',
        disabled ? 'text-muted' : 'cursor-pointer hover:bg-ink/6',
      )}
    >
      <input
        type={type}
        name={name}
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
        className="size-4 shrink-0 accent-[var(--verdigris)]"
      />
      {swatch}
      <span className="min-w-0 flex-1">
        {label}
        {note ? (
          <>
            {' '}
            <span className="text-xs">({note})</span>
          </>
        ) : null}
      </span>
      {sealed ? (
        <>
          {' '}
          <span className="shrink-0 text-wax" title={t('legend.sealed')}>
            <Lock className="size-3.5" aria-hidden />
            <span className="sr-only">{t('legend.sealed')}</span>
          </span>
        </>
      ) : null}
    </label>
  )
}
