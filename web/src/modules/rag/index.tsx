import './i18n'

import { Link } from '@tanstack/react-router'
import { BookMarked } from 'lucide-react'
import { lazy, type ReactNode, Suspense } from 'react'
import { useTranslation } from 'react-i18next'

import { navLinkClass } from '@/components/nav/styles'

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

/** The sidebar link to the module (rendered for DMs in their own view). */
export function RagNavLink({ onNavigate }: RagNavLinkProps): ReactNode {
  const { t } = useTranslation('rag')
  return (
    <Link to="/sourcebooks" className={navLinkClass} onClick={onNavigate}>
      <BookMarked aria-hidden />
      {t('name')}
    </Link>
  )
}

// The page is its own chunk: the sidebar link is all the module adds to the main bundle.
const LazyRagPage = lazy(() => import('./RagPage'))

/** The module's page, loaded on first use. */
export function RagPage(): ReactNode {
  const { t } = useTranslation('rag')
  return (
    <Suspense fallback={<p className="text-muted">{t('loading')}</p>}>
      <LazyRagPage />
    </Suspense>
  )
}
