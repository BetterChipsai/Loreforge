import { useId } from 'react'
import { useTranslation } from 'react-i18next'

import type { MapView } from '@/api/maps'

import { floorsOf, overlaysOf } from './editorModel'

/**
 * Which floor the editor shows (the base image, or a floor, whose pins are then edited) and which
 * overlays are drawn on top. Only there when the map has floors or overlays.
 */
export function LayerSwitcher({
  map,
  floorId,
  onFloor,
  overlayIds,
  onOverlays,
}: {
  map: MapView
  floorId: string | null
  onFloor: (floorId: string | null) => void
  overlayIds: ReadonlySet<string>
  onOverlays: (ids: Set<string>) => void
}) {
  const { t } = useTranslation('mapEditor')
  const { t: maps } = useTranslation('maps')
  const name = useId()
  const floors = floorsOf(map)
  const overlays = overlaysOf(map)
  if (floors.length === 0 && overlays.length === 0) return null

  const choices: { id: string | null; label: string }[] = [
    { id: null, label: map.baseLabel ?? maps('baseLabel') },
    ...floors.map((floor) => ({
      id: floor.id,
      label: floor.image ? floor.name : t('canvas.noImage', { name: floor.name }),
    })),
  ]

  return (
    <div className="flex flex-wrap gap-x-8 gap-y-3">
      {floors.length > 0 ? (
        <fieldset className="flex flex-wrap items-center gap-x-4 gap-y-1">
          <legend className="float-left mr-3 text-sm font-medium">{t('canvas.floor')}</legend>
          {choices.map((choice) => (
            <label key={choice.id ?? 'base'} className="inline-flex min-h-6 items-center gap-2 text-sm">
              <input
                type="radio"
                name={name}
                className="size-4 accent-[var(--verdigris)]"
                checked={floorId === choice.id}
                onChange={() => onFloor(choice.id)}
              />
              {choice.label}
            </label>
          ))}
        </fieldset>
      ) : null}
      {overlays.length > 0 ? (
        <fieldset className="flex flex-wrap items-center gap-x-4 gap-y-1">
          <legend className="float-left mr-3 text-sm font-medium">{t('canvas.overlays')}</legend>
          {overlays.map((overlay) => (
            <label key={overlay.id} className="inline-flex min-h-6 items-center gap-2 text-sm">
              <input
                type="checkbox"
                className="size-4 accent-[var(--verdigris)]"
                checked={overlayIds.has(overlay.id)}
                onChange={(event) => {
                  const next = new Set(overlayIds)
                  if (event.target.checked) next.add(overlay.id)
                  else next.delete(overlay.id)
                  onOverlays(next)
                }}
              />
              {overlay.image ? overlay.name : t('canvas.noImage', { name: overlay.name })}
            </label>
          ))}
        </fieldset>
      ) : null}
    </div>
  )
}
