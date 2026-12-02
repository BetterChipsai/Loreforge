import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'

import { brand } from '@/lib/brand'

import { LanguageSwitcher } from './LanguageSwitcher'
import { ThemeSwitcher } from './ThemeSwitcher'
import { UpdatedBanner } from './UpdatedBanner'

/** Layout for pages used before signing in: setup, login, invites and password resets. */
export function AuthLayout({ children }: { children: ReactNode }) {
  const { t } = useTranslation()
  return (
    <div className="min-h-dvh bg-bg text-ink">
      <a
        href="#main"
        className="sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-50 focus:rounded-sm focus:bg-surface focus:px-3 focus:py-2"
      >
        {t('app.skipToContent')}
      </a>
      <header className="flex h-14 items-center gap-1 border-b border-line px-2 md:px-5">
        <Link to="/" className="rounded-sm px-2 py-1 font-serif text-lg font-semibold tracking-tight">
          {brand.productName}
        </Link>
        <div className="ml-auto flex items-center gap-1">
          <LanguageSwitcher />
          <ThemeSwitcher />
        </div>
      </header>
      <UpdatedBanner />
      <main
        id="main"
        tabIndex={-1}
        className="mx-auto w-full max-w-md px-4 py-10 focus:outline-none md:py-16"
      >
        {children}
      </main>
    </div>
  )
}
