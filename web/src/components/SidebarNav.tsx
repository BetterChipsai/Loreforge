import { RagNavLink } from '@rag-module'
import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import {
  Blocks,
  DatabaseBackup,
  House,
  Library,
  Map as MapIcon,
  Settings,
  Tag,
  Trash2,
  Users,
} from 'lucide-react'
import { type ReactNode, useId } from 'react'
import { useTranslation } from 'react-i18next'

import { universesQuery } from '@/api/content'
import { useViewerScope } from '@/api/viewer'
import type { PageKind } from '@/kinds/meta'
import { setCurrentUniverse, useCurrentUniverse } from '@/lib/currentUniverse'

import { AssistantNavLink } from './nav/AssistantNavLink'
import { CharacterList, SessionList } from './nav/PageLists'
import { PageTree } from './nav/PageTree'
import { RecorderNavLink } from './nav/RecorderNavLink'
import { navLinkClass as linkClass } from './nav/styles'
import { TranscriptsNavLink } from './nav/TranscriptsNavLink'
import { UpdatesNavLink } from './nav/UpdatesNavLink'
import { NewPageButton } from './NewPageButton'

const PLACES: readonly PageKind[] = ['region', 'site']
const ARTICLES: readonly PageKind[] = ['generic']

/**
 * Navigation (SPEC §10): the universe switcher; regions & sites, characters with filters, sessions,
 * the articles tree and the maps of the current universe; and (for DMs) administration.
 */
export function SidebarNav({ onNavigate }: { onNavigate?: () => void }) {
  const { t } = useTranslation()
  const { t: tm } = useTranslation('maps')
  const scope = useViewerScope()
  const remembered = useCurrentUniverse()
  const universes = useQuery(universesQuery(scope))
  const list = universes.data ?? []
  const universe = list.find((item) => item.id === remembered) ?? list[0]
  // Rendered twice on phones (sidebar and drawer), so ids must be unique per instance.
  const ids = { universe: useId(), admin: useId() }

  return (
    <nav aria-label={t('nav.label')} className="flex flex-col gap-6 p-4">
      <section className="flex flex-col gap-2">
        <label htmlFor={ids.universe} className="px-2 text-sm font-medium text-muted">
          {t('nav.universe')}
        </label>
        {list.length > 0 ? (
          <select
            id={ids.universe}
            className="h-9 rounded-sm border border-control-border bg-surface px-2 text-sm"
            value={universe?.id ?? ''}
            onChange={(event) => setCurrentUniverse(event.target.value)}
          >
            {list.map((item) => (
              <option key={item.id} value={item.id}>
                {item.name}
              </option>
            ))}
          </select>
        ) : (
          <p className="px-2 text-sm text-muted">
            {scope.isDm ? t('nav.noUniversesDm') : t('nav.noUniverses')}
          </p>
        )}
        <Link to="/" className={linkClass} onClick={onNavigate} activeOptions={{ exact: true }}>
          <House aria-hidden />
          {t('nav.allUniverses')}
        </Link>
      </section>

      {universe ? (
        <>
          <NavSection
            title={t('nav.places')}
            action={
              scope.isDm ? (
                <NewPageButton universeId={universe.id} kinds={PLACES} compact label={t('nav.newPlace')} />
              ) : null
            }
          >
            <PageTree
              universeId={universe.id}
              kinds={PLACES}
              empty={t('nav.noPlaces')}
              onNavigate={onNavigate}
            />
          </NavSection>
          <NavSection
            title={t('nav.characters')}
            action={
              scope.isDm ? (
                <NewPageButton
                  universeId={universe.id}
                  kinds={['character']}
                  compact
                  label={t('nav.newCharacter')}
                />
              ) : null
            }
          >
            <CharacterList universeId={universe.id} onNavigate={onNavigate} />
          </NavSection>
          <NavSection
            title={t('nav.sessions')}
            action={
              scope.isDm ? (
                <NewPageButton
                  universeId={universe.id}
                  kinds={['sessionLog']}
                  compact
                  label={t('nav.newSession')}
                />
              ) : null
            }
          >
            <SessionList universeId={universe.id} onNavigate={onNavigate} />
          </NavSection>
          <NavSection
            title={t('nav.articles')}
            action={
              scope.isDm ? (
                <NewPageButton
                  universeId={universe.id}
                  kinds={ARTICLES}
                  compact
                  label={t('nav.newArticle')}
                />
              ) : null
            }
          >
            <PageTree
              universeId={universe.id}
              kinds={ARTICLES}
              empty={t('nav.noPages')}
              onNavigate={onNavigate}
            />
          </NavSection>
          {/* The maps page lists the current universe's maps (SPEC §8). */}
          <Link to="/maps" className={linkClass} onClick={onNavigate}>
            <MapIcon aria-hidden />
            {tm('title')}
          </Link>
        </>
      ) : null}
      <AssistantNavLink onNavigate={onNavigate} />
      {scope.isDm ? <RagNavLink onNavigate={onNavigate} /> : null}
      {scope.isDm ? <RecorderNavLink onNavigate={onNavigate} /> : null}
      {scope.isDm ? <TranscriptsNavLink onNavigate={onNavigate} /> : null}

      {scope.isDm ? (
        <section aria-labelledby={ids.admin} className="flex flex-col gap-1">
          <h2 id={ids.admin} className="px-2 text-sm font-medium text-muted">
            {t('nav.adminSection')}
          </h2>
          <Link to="/admin/players" className={linkClass} onClick={onNavigate}>
            <Users aria-hidden />
            {t('nav.players')}
          </Link>
          <Link to="/admin/universes" className={linkClass} onClick={onNavigate}>
            <Library aria-hidden />
            {t('nav.universes')}
          </Link>
          <Link to="/admin/tags" className={linkClass} onClick={onNavigate}>
            <Tag aria-hidden />
            {t('nav.tags')}
          </Link>
          <Link to="/admin/trash" className={linkClass} onClick={onNavigate}>
            <Trash2 aria-hidden />
            {t('nav.trash')}
          </Link>
          <Link to="/admin/backup" className={linkClass} onClick={onNavigate}>
            <DatabaseBackup aria-hidden />
            {t('nav.backup')}
          </Link>
          <Link to="/admin/settings" className={linkClass} onClick={onNavigate}>
            <Settings aria-hidden />
            {t('nav.settings')}
          </Link>
          <Link to="/admin/modules" className={linkClass} onClick={onNavigate}>
            <Blocks aria-hidden />
            {t('nav.modules')}
          </Link>
          <UpdatesNavLink onNavigate={onNavigate} />
        </section>
      ) : null}
    </nav>
  )
}

function NavSection({ title, action, children }: { title: string; action: ReactNode; children: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="flex flex-col gap-1">
      <div className="flex items-center justify-between gap-2 px-2">
        <h2 id={id} className="text-sm font-medium text-muted">
          {title}
        </h2>
        {action}
      </div>
      {children}
    </section>
  )
}
