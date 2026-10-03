import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import type { ViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { brand } from '@/lib/brand'
import { useErrorMessage } from '@/lib/errors'

import { homeQuery } from './api'
import { DmDashboard } from './DmDashboard'
import { PlayerHome } from './PlayerHome'
import { UniverseList } from './UniverseList'

/**
 * The home screen (SPEC §7). The server decides which one the viewer gets: a player (or a DM
 * viewing as one) gets their feed, a DM their dashboard. Both end with the universes.
 */
export function HomePage({ scope }: { scope: ViewerScope }) {
  const { t } = useTranslation('home')
  const { t: common } = useTranslation()
  const toMessage = useErrorMessage()
  const home = useQuery(homeQuery(scope))

  if (home.isPending) return <p className="text-muted">{common('common.loading')}</p>
  if (home.isError) return <Alert tone="error">{toMessage(home.error).message}</Alert>

  const { feed, dashboard, universes } = home.data
  return (
    <div className="flex max-w-3xl flex-col gap-10">
      {dashboard ? (
        <>
          <Header title={t('dashboard.title')} intro={t('dashboard.intro')} />
          {universes.length > 0 ? (
            <DmDashboard dashboard={dashboard} universes={universes} now={home.dataUpdatedAt} />
          ) : (
            <div className="flex flex-col items-start gap-3">
              <p className="text-muted">{t('dashboard.empty')}</p>
              <Button asChild variant="primary">
                <Link to="/admin/universes">{t('dashboard.createUniverse')}</Link>
              </Button>
            </div>
          )}
        </>
      ) : (
        <>
          <Header title={t('player.title', { product: brand.productName })} intro={t('player.intro')} />
          {universes.length === 0 ? (
            <p className="text-muted">{t('player.empty')}</p>
          ) : feed ? (
            <PlayerHome
              feed={feed}
              scope={scope}
              showUniverse={universes.length > 1}
              now={home.dataUpdatedAt}
            />
          ) : null}
        </>
      )}
      <UniverseList universes={universes} isDm={scope.isDm} />
    </div>
  )
}

function Header({ title, intro }: { title: string; intro: string }) {
  return (
    <header>
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{title}</h1>
      <p className="mt-2 font-serif text-read text-muted">{intro}</p>
    </header>
  )
}
