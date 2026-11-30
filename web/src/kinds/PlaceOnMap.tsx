import { Link } from '@tanstack/react-router'
import { MapIcon, MapPin, MapPinPlus } from 'lucide-react'
import { useId } from 'react'
import { useTranslation } from 'react-i18next'

import type { PageView } from '@/api/content'
import { mapHref } from '@/api/maps'

import { fieldMaps, hasMapField, placementHref, placementsOf, placeOnMap } from './placement'

const linkClass =
  'inline-flex min-h-6 items-center gap-1.5 text-verdigris underline underline-offset-2 [&_svg]:size-4'

/**
 * "Show on map" in a page's header (ADR-138): the map opened on the page's own pin or area, or,
 * without one, "Open {{map}}" for a map the page lists or that depicts it. Any kind of page gets
 * it once the viewer can see such a place or map; everything comes from their own projection
 * (INV-8), so a player never learns of a hidden pin, area or map from it.
 */
export function PlaceOnMap({ page }: { page: PageView }) {
  const { t } = useTranslation('mapViewer')
  const describedBy = useId()
  const place = placeOnMap(page)
  if (!place) return null
  return (
    <p className="mt-3 flex flex-wrap items-baseline gap-x-2 text-sm">
      {place.kind === 'placement' ? (
        <>
          {/* The map's title describes the link, so the link itself reads as the action. */}
          <Link {...placementHref(place.placement)} aria-describedby={describedBy} className={linkClass}>
            <MapPin aria-hidden />
            {t('derived.showOnMap')}
          </Link>
          <span id={describedBy} className="text-muted">
            {t('place.onMap', { map: place.placement.map.title })}
          </span>
        </>
      ) : (
        <Link {...mapHref(place.map.id)} className={linkClass}>
          <MapIcon aria-hidden />
          {t('place.openMap', { map: place.map.title })}
        </Link>
      )}
    </p>
  )
}

/**
 * The DM's hint that a region or site has no place to show on a map yet (no "Show on map"), with
 * a way to the editor of the first map it lists or that depicts it (ADR-138). A pin or an area is
 * linked to the page from the map's side. Places on a map depicting the page don't count, but once
 * the page is marked on the map the hint names, it is gone: it never asks for what is done. Shown
 * among the DM's page tools only, so never under "View as".
 */
export function NotMarkedHint({ page }: { page: PageView }) {
  const { t } = useTranslation('mapViewer')
  if (!hasMapField(page.kind) || placeOnMap(page)?.kind === 'placement') return null
  const map = fieldMaps(page)[0] ?? page.derived?.maps?.[0]
  if (!map || placementsOf(page.derived).some((placement) => placement.map.id === map.id)) return null
  return (
    <p className="flex flex-wrap items-baseline gap-x-2 text-sm text-muted">
      <span>{t('place.notMarked')}</span>
      <Link to="/maps/$mapId/edit" params={{ mapId: map.id }} className={linkClass}>
        <MapPinPlus aria-hidden />
        {t('place.markOn', { map: map.title })}
      </Link>
    </p>
  )
}
