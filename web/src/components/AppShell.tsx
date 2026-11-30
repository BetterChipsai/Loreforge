import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'

import { brand } from '@/lib/brand'

import { LanguageSwitcher } from './LanguageSwitcher'
import { MobileNav } from './MobileNav'
import { SearchPalette } from './search/SearchPalette'
import { SidebarNav } from './SidebarNav'
import { ThemeSwitcher } from './ThemeSwitcher'
import { UpdatedBanner } from './UpdatedBanner'
import { UserMenu } from './UserMenu'
import { ViewAsBanner, ViewAsSwitcher } from './ViewAs'

export function AppShell({ children }: { children: ReactNode }) {
  const { t } = useTranslation()

  return (
    <div className="min-h-dvh bg-bg text-ink">
      <a
        href="#main"
        className="sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-50 focus:rounded-sm focus:bg-surface focus:px-3 focus:py-2"
      >
        {t('app.skipToContent')}
      </a>
      <header className="sticky top-0 z-30 flex h-14 items-center gap-1 border-b border-line bg-bg/95 px-2 backdrop-blur-sm md:px-5">
        <MobileNav />
        <Link
          to="/"
          className="min-w-0 truncate rounded-sm px-2 py-1 font-serif text-lg font-semibold tracking-tight"
        >
          {brand.productName}
        </Link>
        <div className="flex flex-1 justify-end md:justify-center md:px-4">
          <SearchPalette />
        </div>
        <div className="flex items-center gap-1">
          <ViewAsSwitcher />
          <LanguageSwitcher />
          <ThemeSwitcher />
          <UserMenu />
        </div>
      </header>
      <ViewAsBanner />
      {/* In the flow, not stuck under the header: it scrolls away with the page, so no bar an
          editor sticks there (the page editor's save bar, say) can cover it. */}
      <UpdatedBanner />
      <div className="mx-auto flex max-w-screen-2xl">
        <aside className="sticky top-14 hidden h-[calc(100dvh-3.5rem)] w-64 shrink-0 overflow-y-auto border-r border-line md:block">
          <SidebarNav />
        </aside>
        <main
          id="main"
          tabIndex={-1}
          className="min-w-0 flex-1 px-4 py-8 focus:outline-none md:px-10 md:py-12"
        >
          {children}
        </main>
      </div>
    </div>
  )
}
