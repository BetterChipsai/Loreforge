import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Map as MapIcon } from 'lucide-react'
import { useState } from 'react'
import { Trans, useTranslation } from 'react-i18next'

import { type PageLink, pageHref, universesQuery } from '@/api/content'
import { mapHref, mapImageUrl, type MapSummary, mapsQuery } from '@/api/maps'
import { usePlayers } from '@/api/users'
import { useViewerScope, type ViewerScope } from '@/api/viewer'
import { SealLabel } from '@/components/audience'
import { Alert } from '@/components/ui/alert'
import { useCurrentUniverse } from '@/lib/currentUniverse'
import { useErrorMessage } from '@/lib/errors'
import { useDocumentTitle } from '@/lib/useDocumentTitle'
import { NewMapButton } from '@/maps/editor/NewMapButton'

/** The maps of the current universe (SPEC §8), as the viewer may see them. */
export function MapsIndexPage() {
  const { t } = useTranslation()
  const { t: tm } = useTranslation('maps')
  const { t: tv } = useTranslation('mapViewer')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const remembered = useCurrentUniverse()
  const universes = useQuery(universesQuery(scope))
  useDocumentTitle(tm('title'))
  const list = universes.data ?? []
  const universe = list.find((item) => item.id === remembered) ?? list[0]

  return (
    <div className="flex max-w-3xl flex-col gap-8">
      <header className="flex flex-wrap items-end justify-between gap-3">
        <div className="flex flex-col gap-1">
          <h1 className="font-serif text-2xl font-semibold md:text-3xl">{tm('title')}</h1>
          {universe ? (
            <p className="font-serif text-read text-muted">
              {tv('list.subtitle', { universe: universe.name })}
            </p>
          ) : null}
        </div>
        {universe && scope.isDm ? <NewMapButton universeId={universe.id} /> : null}
      </header>
      {universes.isPending ? (
        <p role="status" className="text-muted">
          {t('common.loading')}
        </p>
      ) : universes.isLoadingError ? (
        <Alert tone="error">{toMessage(universes.error).message}</Alert>
      ) : universe ? (
        <MapList universeId={universe.id} scope={scope} />
      ) : (
        <p className="text-muted">{tv('list.noUniverse')}</p>
      )}
    </div>
  )
}

function MapList({ universeId, scope }: { universeId: string; scope: ViewerScope }) {
  const { t } = useTranslation()
  const { t: tv } = useTranslation('mapViewer')
  const toMessage = useErrorMessage()
  const maps = useQuery(mapsQuery(scope, universeId))
  const { names } = usePlayers(scope.isDm)

  if (maps.isPending) {
    return (
      <p role="status" className="text-muted">
        {t('common.loading')}
      </p>
    )
  }
  if (maps.isLoadingError) return <Alert tone="error">{toMessage(maps.error).message}</Alert>
  if (maps.data.length === 0) {
    return <p className="text-muted">{scope.isDm ? tv('list.emptyDm') : tv('list.empty')}</p>
  }
  return (
    <ul className="divide-y divide-line border-y border-line">
      {maps.data.map((map) => (
        <MapRow key={map.id} map={map} isDm={scope.isDm} names={names} />
      ))}
    </ul>
  )
}

function MapRow({ map, isDm, names }: { map: MapSummary; isDm: boolean; names: Map<string, string> }) {
  const { t: tv } = useTranslation('mapViewer')
  const dm = isDm ? map.dm : undefined
  return (
    <li className="flex items-start gap-4 py-3">
      <Thumbnail map={map} />
      <div className="flex min-w-0 flex-col gap-1">
        <Link {...mapHref(map.id)} className="font-serif text-read font-semibold hover:underline">
          {map.title}
        </Link>
        {map.depicts ? (
          <p className="text-sm text-muted">
            <Trans t={tv} i18nKey="list.depicts" components={{ page: <DepictsLink page={map.depicts} /> }} />
          </p>
        ) : null}
        {dm && dm.effectiveAudience.kind !== 'allPlayers' ? (
          <SealLabel audience={dm.audience} effective={dm.effectiveAudience} names={names} />
        ) : null}
      </div>
    </li>
  )
}

/**
 * The page a map shows, as the link in "Shows <page />". Its title is content: it is a React child
 * here, never a value of the `Trans` around it, which parses its string as markup (INV-7). What
 * `Trans` passes as children is ignored.
 */
function DepictsLink({ page }: { page: PageLink }) {
  return (
    <Link {...pageHref(page)} className="text-ink underline underline-offset-2">
      {page.title}
    </Link>
  )
}

/** The base image's thumbnail (decorative: the title says what it is); a plain tile without one. */
function Thumbnail({ map }: { map: MapSummary }) {
  // Remembered per file, so a replaced image gets its own try.
  const [failed, setFailed] = useState<string | null>(null)
  const box = 'h-16 w-24 shrink-0 rounded-sm border border-line'
  const src = map.image ? mapImageUrl(map.image.id, 'thumb') : null
  if (!src || failed === src) {
    return (
      <span className={`${box} grid place-items-center bg-surface text-muted`}>
        <MapIcon className="size-5" aria-hidden />
      </span>
    )
  }
  return (
    <img
      src={src}
      alt=""
      loading="lazy"
      decoding="async"
      className={`${box} object-cover`}
      onError={() => setFailed(src)}
    />
  )
}
