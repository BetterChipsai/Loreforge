import { useQuery } from '@tanstack/react-query'
import { createFileRoute, Link } from '@tanstack/react-router'
import { useEffect } from 'react'
import { useTranslation } from 'react-i18next'

import { ApiRequestError } from '@/api/client'
import { pageHref, treeQuery, universeQuery } from '@/api/content'
import { usePlayers } from '@/api/users'
import { useViewerScope } from '@/api/viewer'
import { SealLabel } from '@/components/audience'
import { NewPageButton } from '@/components/NewPageButton'
import { NotFound } from '@/components/NotFound'
import { Alert } from '@/components/ui/alert'
import { setCurrentUniverse } from '@/lib/currentUniverse'
import { useErrorMessage } from '@/lib/errors'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

/** A universe's home: its home page and its top-level pages (SPEC §3). */
export const Route = createFileRoute('/_app/u/$universeId')({
  component: UniverseHome,
})

function UniverseHome() {
  const { t } = useTranslation()
  const { universeId } = Route.useParams()
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const universe = useQuery(universeQuery(scope, universeId))
  const tree = useQuery(treeQuery(scope, universeId))
  const { names } = usePlayers(scope.isDm)
  useDocumentTitle(universe.data?.name)
  useEffect(() => {
    if (universe.data) setCurrentUniverse(universe.data.id)
  }, [universe.data])

  if (universe.isPending) {
    return (
      <p role="status" className="text-muted">
        {t('common.loading')}
      </p>
    )
  }
  // A failed background refetch keeps showing what was loaded.
  if (universe.isLoadingError) {
    if (universe.error instanceof ApiRequestError && universe.error.status === 404) return <NotFound />
    return <Alert tone="error">{toMessage(universe.error).message}</Alert>
  }
  const roots = (tree.data ?? []).filter((node) => !node.parentId)

  return (
    <div className="flex max-w-3xl flex-col gap-8">
      <header className="flex flex-col gap-2">
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{universe.data.name}</h1>
        {universe.data.summary ? (
          <p className="font-serif text-read text-muted">{universe.data.summary}</p>
        ) : null}
        {universe.data.dm && universe.data.dm.audience.kind !== 'allPlayers' ? (
          <SealLabel audience={universe.data.dm.audience} names={names} />
        ) : null}
        {universe.data.homePage ? (
          <Link {...pageHref(universe.data.homePage)} className="text-verdigris underline underline-offset-4">
            {t('universe.openHome', { title: universe.data.homePage.title })}
          </Link>
        ) : null}
      </header>
      <section aria-labelledby="universe-pages" className="flex flex-col gap-3">
        <div className="flex items-center justify-between gap-3">
          <h2 id="universe-pages" className="text-sm font-medium text-muted">
            {t('universe.pages')}
          </h2>
          {scope.isDm ? <NewPageButton universeId={universeId} /> : null}
        </div>
        {roots.length === 0 ? (
          <p className="text-muted">{scope.isDm ? t('universe.emptyDm') : t('universe.empty')}</p>
        ) : (
          <ul className="divide-y divide-line border-y border-line">
            {roots.map((node) => (
              <li key={node.id} className="py-2">
                <Link {...pageHref(node)} className="font-serif text-read hover:underline">
                  {node.title}
                </Link>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  )
}
