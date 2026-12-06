import './i18n'

import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { BookMarked } from 'lucide-react'
import { lazy, type ReactNode, Suspense } from 'react'
import { useTranslation } from 'react-i18next'

import { useViewerScope } from '@/api/viewer'
import { navLinkClass } from '@/components/nav/styles'

import { ragModuleQuery } from './api/client'

/**
 * The optional Sourcebooks module: the DM's own rulebook library, backed by the RAG service through
 * the server's `/api/v1/rag` gateway (cargo feature `rag`). Builds without `LOREFORGE_FEATURES=rag`
 * get `disabled.tsx` in its place (vite.config.ts), which exports the same names, inert.
 */
export const ragEnabled: boolean = true

/** Forgets what the module remembered in this browser tab (its chat); called on sign-out. */
// eslint-disable-next-line react-refresh/only-export-components -- the module's one non-component hook for the app
export { forgetRagTab } from './transcript'

export interface RagNavLinkProps {
  onNavigate?: (() => void) | undefined
}

/** The sidebar link to the module (rendered for DMs in their own view), while it is switched on. */
export function RagNavLink({ onNavigate }: RagNavLinkProps): ReactNode {
  const { t } = useTranslation('rag')
  const scope = useViewerScope()
  const module = useQuery({ ...ragModuleQuery(scope), enabled: scope.isDm })
  if (!module.data?.enabled) return null
  return (
    <Link to="/sourcebooks" className={navLinkClass} onClick={onNavigate}>
      <BookMarked aria-hidden />
      {t('name')}
    </Link>
  )
}

// The page and the Modules card are chunks of their own: the sidebar link is all the module adds to
// the main bundle.
const LazyRagPage = lazy(() => import('./RagPage'))
const LazyModuleCard = lazy(() => import('./ModuleCard'))

/** The module's page, loaded on first use. */
export function RagPage(): ReactNode {
  const { t } = useTranslation('rag')
  return (
    <Suspense fallback={<p className="text-muted">{t('loading')}</p>}>
      <LazyRagPage />
    </Suspense>
  )
}

/** The module's card on Admin → Modules (ADR-147): its on/off switch. */
export function RagModuleCard(): ReactNode {
  const { t } = useTranslation('rag')
  return (
    <Suspense fallback={<p className="text-muted">{t('loading')}</p>}>
      <LazyModuleCard />
    </Suspense>
  )
}
