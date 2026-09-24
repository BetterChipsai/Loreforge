import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import { useDocumentTitle } from '@/lib/useDocumentTitle'

export function NotFound() {
  const { t } = useTranslation()
  useDocumentTitle(t('notFound.title'))

  return (
    <div className="max-w-[68ch]">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('notFound.title')}</h1>
      <p className="mt-3 font-serif text-read text-muted">{t('notFound.body')}</p>
      <Link to="/" className="mt-6 inline-block text-sm text-verdigris underline underline-offset-4">
        {t('notFound.home')}
      </Link>
    </div>
  )
}
