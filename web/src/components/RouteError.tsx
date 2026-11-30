import { type ErrorComponentProps, useRouter } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import { isChunkLoadError } from '@/app/versionWatch'
import { Button } from '@/components/ui/button'
import { brand } from '@/lib/brand'
import { reloadPage } from '@/lib/reload'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

/**
 * Shown when a route fails to load or render. Never displays raw error details. When a part of the
 * app's code couldn't be loaded, most likely because the server was updated since the page loaded
 * (ADR-141), it offers to reload instead of trying again: another try would ask for the same
 * missing file.
 */
export function RouteError({ error, reset }: ErrorComponentProps) {
  const { t } = useTranslation()
  const router = useRouter()
  const outdated = isChunkLoadError(error)
  const title = outdated ? t('error.outdated.title') : t('error.title')
  useDocumentTitle(title)

  return (
    <div role="alert" className="max-w-[68ch]">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{title}</h1>
      <p className="mt-3 font-serif text-read text-muted">
        {outdated ? t('error.outdated.body', { product: brand.productName }) : t('error.body')}
      </p>
      {outdated ? (
        <Button className="mt-6" onClick={reloadPage}>
          {t('error.outdated.reload')}
        </Button>
      ) : (
        <Button
          className="mt-6"
          onClick={() => {
            reset()
            void router.invalidate()
          }}
        >
          {t('error.retry')}
        </Button>
      )}
    </div>
  )
}
