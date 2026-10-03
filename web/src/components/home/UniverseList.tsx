import { Link } from '@tanstack/react-router'
import { useId } from 'react'
import { useTranslation } from 'react-i18next'

import { pageHref, type UniverseView } from '@/api/content'
import { usePlayers } from '@/api/users'
import { SealLabel } from '@/components/audience'

/**
 * The universes the viewer may see, each with its home page when the viewer may see that too. A
 * DM's universes carry the seal while players can't see all of them.
 */
export function UniverseList({ universes, isDm }: { universes: UniverseView[]; isDm: boolean }) {
  const { t } = useTranslation('home')
  const titleId = useId()
  const { names } = usePlayers(isDm)
  if (universes.length === 0) return null

  return (
    <section aria-labelledby={titleId} className="flex flex-col gap-3">
      <h2 id={titleId} className="font-serif text-xl font-semibold">
        {t('universes.title')}
      </h2>
      <ul className="divide-y divide-line border-y border-line">
        {universes.map((universe) => (
          <li key={universe.id} className="flex flex-col gap-1 py-4">
            <Link
              to="/u/$universeId"
              params={{ universeId: universe.id }}
              className="self-start font-serif text-lg font-semibold hover:underline"
            >
              {universe.name}
            </Link>
            {universe.summary ? (
              <p className="max-w-[68ch] font-serif text-read text-muted">{universe.summary}</p>
            ) : null}
            {universe.homePage ? (
              <Link
                {...pageHref(universe.homePage)}
                className="inline-flex min-h-6 items-center self-start text-sm text-verdigris underline underline-offset-4"
              >
                {t('universes.openHome', { title: universe.homePage.title })}
              </Link>
            ) : null}
            {universe.dm && universe.dm.audience.kind !== 'allPlayers' ? (
              <SealLabel audience={universe.dm.audience} names={names} />
            ) : null}
          </li>
        ))}
      </ul>
    </section>
  )
}
