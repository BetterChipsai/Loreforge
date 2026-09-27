import { createFileRoute } from '@tanstack/react-router'
import { CircleAlert, CircleCheck, LoaderCircle } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { $api } from '@/api/client'
import { brand } from '@/lib/brand'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

export const Route = createFileRoute('/_app/')({
  component: HomePage,
})

function HomePage() {
  const { t } = useTranslation()
  useDocumentTitle()
  const health = $api.useQuery('get', '/api/v1/health')

  return (
    <article className="max-w-[68ch]">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">
        {t('home.title', { product: brand.productName })}
      </h1>
      <p className="mt-3 font-serif text-read text-muted">{t('home.intro')}</p>

      <section aria-labelledby="server-status" className="mt-10 border-t border-line pt-4">
        <h2 id="server-status" className="text-sm font-medium text-muted">
          {t('home.status.label')}
        </h2>
        <p role="status" className="mt-2 flex items-center gap-2 text-sm">
          {health.isPending ? (
            <>
              <LoaderCircle className="size-4 animate-spin text-muted" aria-hidden />
              {t('home.status.checking')}
            </>
          ) : health.isError ? (
            <>
              <CircleAlert className="size-4 text-wax" aria-hidden />
              {t('home.status.error')}
            </>
          ) : (
            <>
              <CircleCheck className="size-4 text-verdigris" aria-hidden />
              {t('home.status.ok', { version: health.data.version })}
            </>
          )}
        </p>
      </section>
    </article>
  )
}
