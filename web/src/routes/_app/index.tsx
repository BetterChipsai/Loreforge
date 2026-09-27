import { useQuery } from '@tanstack/react-query'
import { createFileRoute, Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import { pageHref, universesQuery } from '@/api/content'
import { usePlayers } from '@/api/users'
import { useViewerScope } from '@/api/viewer'
import { SealLabel } from '@/components/audience'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { brand } from '@/lib/brand'
import { useErrorMessage } from '@/lib/errors'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

export const Route = createFileRoute('/_app/')({
  component: HomePage,
})

/** "All universes" (SPEC §3). The player feed and DM dashboard arrive in M7. */
function HomePage() {
  const { t } = useTranslation()
  useDocumentTitle()
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const universes = useQuery(universesQuery(scope))
  const { names } = usePlayers(scope.isDm)

  return (
    <div className="flex max-w-3xl flex-col gap-8">
      <header>
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">
          {t('home.title', { product: brand.productName })}
        </h1>
        <p className="mt-2 font-serif text-read text-muted">{t('home.intro')}</p>
      </header>
      {universes.isError ? <Alert tone="error">{toMessage(universes.error).message}</Alert> : null}
      {universes.data?.length === 0 ? (
        <div className="flex flex-col items-start gap-3">
          <p className="text-muted">{scope.isDm ? t('home.emptyDm') : t('home.empty')}</p>
          {scope.isDm ? (
            <Button asChild variant="primary">
              <Link to="/admin/universes">{t('home.createUniverse')}</Link>
            </Button>
          ) : null}
        </div>
      ) : null}
      {universes.data?.length ? (
        <section aria-labelledby="universes-title">
          <h2 id="universes-title" className="text-sm font-medium text-muted">
            {t('home.universes')}
          </h2>
          <ul className="mt-2 divide-y divide-line border-y border-line">
            {universes.data.map((universe) => (
              <li key={universe.id} className="flex flex-col gap-1 py-4">
                <Link
                  to="/u/$universeId"
                  params={{ universeId: universe.id }}
                  className="font-serif text-xl font-semibold hover:underline"
                >
                  {universe.name}
                </Link>
                {universe.summary ? (
                  <p className="font-serif text-read text-muted">{universe.summary}</p>
                ) : null}
                {universe.homePage ? (
                  <Link
                    {...pageHref(universe.homePage)}
                    className="text-sm text-verdigris underline underline-offset-4"
                  >
                    {t('universe.openHome', { title: universe.homePage.title })}
                  </Link>
                ) : null}
                {universe.dm && universe.dm.audience.kind !== 'allPlayers' ? (
                  <SealLabel audience={universe.dm.audience} names={names} />
                ) : null}
              </li>
            ))}
          </ul>
        </section>
      ) : null}
    </div>
  )
}
