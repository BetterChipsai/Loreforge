import { RefreshCw } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { useServerUpdated, type VersionWatch, versionWatch } from '@/app/versionWatch'
import { Button } from '@/components/ui/button'
import { brand } from '@/lib/brand'
import { cn } from '@/lib/cn'
import { reloadPage } from '@/lib/reload'

/**
 * A quiet, lasting notice once the server was updated while this page was open (ADR-141): the app's
 * code may no longer match it. Reloading is the reader's choice, never forced, since an editor may
 * hold text that isn't saved yet.
 */
export function UpdatedBanner({ watch = versionWatch }: { watch?: VersionWatch }) {
  const { t } = useTranslation()
  const updated = useServerUpdated(watch)

  return (
    <div
      role={updated ? 'region' : undefined}
      aria-label={updated ? t('app.updated.label') : undefined}
      className={cn(
        updated &&
          'flex flex-wrap items-center justify-center gap-x-4 gap-y-1 border-b border-line bg-surface px-4 py-2 text-sm text-ink',
      )}
    >
      {/* Always there, so screen readers announce the message when it appears. */}
      <p role="status" className={cn(updated && 'flex items-center gap-2')}>
        {updated ? (
          <>
            <RefreshCw className="size-4 shrink-0 text-muted" aria-hidden />
            {t('app.updated.message', { product: brand.productName })}
          </>
        ) : null}
      </p>
      {updated ? (
        <Button variant="secondary" size="sm" onClick={reloadPage}>
          {t('app.updated.reload')}
        </Button>
      ) : null}
    </div>
  )
}
