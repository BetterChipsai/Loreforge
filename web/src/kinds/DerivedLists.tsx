import { Link } from '@tanstack/react-router'
import { useId } from 'react'
import { useTranslation } from 'react-i18next'

import { type PageLink, type PageView, pageHref } from '@/api/content'
import { mapHref } from '@/api/maps'

import { placementHref, placementsOf } from './placement'
import { familyOf } from './relations/select'
import { useKindText } from './text'

function PageLinks({ pages }: { pages: readonly PageLink[] }) {
  return (
    <ul className="mt-1 flex flex-col gap-1">
      {pages.map((page) => (
        <li key={page.id}>
          <Link {...pageHref(page)} className="font-serif text-read hover:underline">
            {page.title}
          </Link>
        </li>
      ))}
    </ul>
  )
}

/**
 * The maps around a page (SPEC §8): those depicting it, and the visible pins and areas linking to
 * it ("On maps", in one list), each with a way to open its map on the pin or the area. The server
 * fills both per viewer.
 */
function MapLists({ page }: { page: PageView }) {
  const { t } = useTranslation('mapViewer')
  const itemId = useId()
  const maps = page.derived?.maps ?? []
  const placements = placementsOf(page.derived)
  return (
    <>
      {maps.length ? (
        <section aria-labelledby="page-maps" className="mt-10 border-t border-line pt-4">
          <h2 id="page-maps" className="text-sm font-medium text-muted">
            {t('derived.maps')}
          </h2>
          <ul className="mt-2 flex flex-col gap-1">
            {maps.map((map) => (
              <li key={map.id}>
                <Link {...mapHref(map.id)} className="font-serif text-read hover:underline">
                  {map.title}
                </Link>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {placements.length ? (
        <section aria-labelledby="page-placements" className="mt-10 border-t border-line pt-4">
          <h2 id="page-placements" className="text-sm font-medium text-muted">
            {t('derived.onMaps')}
          </h2>
          <ul className="mt-2 flex flex-col gap-1">
            {placements.map((placement, index) => (
              <li key={`${placement.kind}:${placement.id}`} className="flex flex-wrap items-baseline gap-x-3">
                {/* Areas say so: a pin and an area for the same place would read the same. */}
                <span id={`${itemId}-${index}`} className="font-serif text-read">
                  {t(placement.kind === 'area' ? 'derived.areaOnMap' : 'derived.pinOnMap', {
                    label: placement.label,
                    map: placement.map.title,
                  })}
                </span>
                {/* The same words on every row: the row's text says which pin or area it shows. */}
                <Link
                  {...placementHref(placement)}
                  aria-describedby={`${itemId}-${index}`}
                  className="inline-flex min-h-6 items-center text-sm text-verdigris underline underline-offset-2"
                >
                  {t('derived.showOnMap')}
                </Link>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
    </>
  )
}

/**
 * Lists derived from what the viewer can see (SPEC §6): family for characters, characters here
 * for regions and sites (including places below), the maps showing the page and the pins and
 * areas on them that link here, and the session logs a page appears in.
 */
export function DerivedLists({ page }: { page: PageView }) {
  const { t } = useTranslation()
  const text = useKindText()
  const derived = page.derived
  const family = page.kind === 'character' ? familyOf(page.relations ?? []) : undefined
  const familyGroups = family
    ? (
        [
          ['parents', family.parents],
          ['children', family.children],
          ['siblings', family.siblings],
          ['spouses', family.spouses],
        ] as const
      ).filter(([, pages]) => pages.length)
    : []
  return (
    <>
      {familyGroups.length ? (
        <section aria-labelledby="page-family" className="mt-10 border-t border-line pt-4">
          <h2 id="page-family" className="text-sm font-medium text-muted">
            {t('derived.family')}
          </h2>
          <div className="mt-2 grid gap-4 sm:grid-cols-2">
            {familyGroups.map(([key, pages]) => (
              <div key={key}>
                <h3 className="text-xs font-medium text-muted">{t(`derived.${key}`)}</h3>
                <PageLinks pages={pages} />
              </div>
            ))}
          </div>
        </section>
      ) : null}
      {derived?.residents?.length ? (
        <section aria-labelledby="page-residents" className="mt-10 border-t border-line pt-4">
          <h2 id="page-residents" className="text-sm font-medium text-muted">
            {page.kind === 'region' ? t('derived.notableCharacters') : t('derived.charactersHere')}
          </h2>
          <ul className="mt-2 flex flex-col gap-1">
            {derived.residents.map((resident) => (
              <li key={`${resident.character.id}:${resident.place.id}`} className="text-sm">
                <Link {...pageHref(resident.character)} className="font-serif text-read hover:underline">
                  {resident.character.title}
                </Link>{' '}
                <span className="text-muted">
                  {resident.kinds.map((kind) => text.resident(kind)).join(', ')}
                  {resident.place.id !== page.id ? (
                    <>
                      {' · '}
                      <Link {...pageHref(resident.place)} className="hover:underline">
                        {resident.place.title}
                      </Link>
                    </>
                  ) : null}
                </span>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      <MapLists page={page} />
      {page.kind === 'sessionLog' && page.mentions?.length ? (
        // SPEC §6.4: the pages this session mentions that the viewer can see.
        <section aria-labelledby="page-mentioned" className="mt-10 border-t border-line pt-4">
          <h2 id="page-mentioned" className="text-sm font-medium text-muted">
            {t('derived.mentioned')}
          </h2>
          <PageLinks pages={page.mentions} />
        </section>
      ) : null}
      {derived?.sessions?.length ? (
        <section aria-labelledby="page-sessions" className="mt-10 border-t border-line pt-4">
          <h2 id="page-sessions" className="text-sm font-medium text-muted">
            {t('derived.sessions')}
          </h2>
          <ul className="mt-2 flex flex-col gap-1">
            {derived.sessions.map((session) => (
              <li key={session.page.id}>
                <Link {...pageHref(session.page)} className="font-serif text-read hover:underline">
                  {session.number !== undefined && session.number !== null
                    ? t('derived.sessionNumbered', { number: session.number, title: session.page.title })
                    : session.page.title}
                </Link>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
    </>
  )
}
