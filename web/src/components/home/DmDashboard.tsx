import { Lock } from 'lucide-react'
import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import type { UniverseView } from '@/api/content'
import { NewPageButton } from '@/components/NewPageButton'
import type { PageKind } from '@/kinds/meta'
import { cn } from '@/lib/cn'
import { useCurrentUniverse } from '@/lib/currentUniverse'

import type { DashboardItem, DashboardView } from './api'
import { PageRow } from './PageRow'

const PLACES: readonly PageKind[] = ['region', 'site']
const CHARACTERS: readonly PageKind[] = ['character']
const SESSIONS: readonly PageKind[] = ['sessionLog']
const ARTICLES: readonly PageKind[] = ['generic']

const sectionTitle = 'font-serif text-xl font-semibold'

/** The DM's home (SPEC §7): quick create, DM-only drafts and recent edits. */
export function DmDashboard({
  dashboard,
  universes,
  now,
}: {
  dashboard: DashboardView
  /** At least one: without universes the home asks the DM to create one instead. */
  universes: UniverseView[]
  /** When the home was fetched. */
  now: number
}) {
  const { t } = useTranslation('home')
  const showUniverse = universes.length > 1

  return (
    <>
      <QuickCreate universes={universes} />
      <DashboardList
        title={t('drafts.title')}
        intro={t('drafts.intro')}
        empty={t('drafts.empty')}
        items={dashboard.drafts}
        sealed
        showUniverse={showUniverse}
        now={now}
      />
      <DashboardList
        title={t('recentEdits.title')}
        empty={t('recentEdits.empty')}
        items={dashboard.recentEdits}
        showUniverse={showUniverse}
        now={now}
      />
    </>
  )
}

/**
 * One button per kind of page, like the sidebar's. The universe defaults to the one the
 * navigation shows; with several, the DM can pick another here without switching the navigation.
 */
function QuickCreate({ universes }: { universes: UniverseView[] }) {
  const { t } = useTranslation('home')
  const ids = { title: useId(), universe: useId() }
  const remembered = useCurrentUniverse()
  const [chosen, setChosen] = useState<string | null>(null)
  const universe =
    universes.find((item) => item.id === chosen) ??
    universes.find((item) => item.id === remembered) ??
    universes[0]
  if (!universe) return null

  return (
    <section aria-labelledby={ids.title} className="flex flex-col gap-3">
      <h2 id={ids.title} className={sectionTitle}>
        {t('quickCreate.title')}
      </h2>
      {universes.length > 1 ? (
        <div className="flex flex-col gap-1">
          <label htmlFor={ids.universe} className="text-sm font-medium text-muted">
            {t('quickCreate.universe')}
          </label>
          <select
            id={ids.universe}
            className="h-10 max-w-xs rounded-sm border border-control-border bg-surface px-2 text-sm"
            value={universe.id}
            onChange={(event) => setChosen(event.target.value)}
          >
            {universes.map((item) => (
              <option key={item.id} value={item.id}>
                {item.name}
              </option>
            ))}
          </select>
        </div>
      ) : null}
      <div className="flex flex-wrap gap-2">
        <NewPageButton universeId={universe.id} kinds={PLACES} label={t('quickCreate.place')} />
        <NewPageButton universeId={universe.id} kinds={CHARACTERS} label={t('quickCreate.character')} />
        <NewPageButton universeId={universe.id} kinds={SESSIONS} label={t('quickCreate.session')} />
        <NewPageButton universeId={universe.id} kinds={ARTICLES} label={t('quickCreate.article')} />
      </div>
    </section>
  )
}

/** A dashboard list. `sealed` marks it DM-only, as the seal does everywhere else (DESIGN.md). */
function DashboardList({
  title,
  intro,
  empty,
  items,
  sealed,
  showUniverse,
  now,
}: {
  title: string
  intro?: string
  empty: string
  items: DashboardItem[]
  sealed?: boolean
  showUniverse: boolean
  now: number
}) {
  const titleId = useId()

  return (
    <section aria-labelledby={titleId} className="flex flex-col gap-3">
      <div className="flex flex-col gap-1">
        <h2 id={titleId} className={cn('flex items-center gap-2', sectionTitle)}>
          {sealed ? <Lock className="size-4 shrink-0 text-wax" aria-hidden /> : null}
          {title}
        </h2>
        {intro ? <p className="text-sm text-muted">{intro}</p> : null}
      </div>
      {items.length > 0 ? (
        <ul className="divide-y divide-line border-y border-line">
          {items.map((item) => (
            <PageRow
              key={item.page.id}
              page={item.page}
              universe={showUniverse ? item.universe.name : undefined}
              changedAt={item.updatedAt}
              now={now}
            />
          ))}
        </ul>
      ) : (
        <p className="text-muted">{empty}</p>
      )}
    </section>
  )
}
