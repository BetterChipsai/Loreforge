import { type ErrorComponentProps, useRouter } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import { Button } from '@/components/ui/button'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

/** Shown when a route fails to load or render. Never displays raw error details. */
export function RouteError({ reset }: ErrorComponentProps) {
  const { t } = useTranslation()
  const router = useRouter()
  useDocumentTitle(t('error.title'))

  return (
    <div role="alert" className="max-w-[68ch]">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('error.title')}</h1>
      <p className="mt-3 font-serif text-read text-muted">{t('error.body')}</p>
      <Button
        className="mt-6"
        onClick={() => {
          reset()
          void router.invalidate()
        }}
      >
        {t('error.retry')}
      </Button>
    </div>
  )
}
