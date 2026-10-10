import { CircleAlert } from 'lucide-react'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { cn } from '@/lib/cn'

/**
 * A page (or a region of one) as printed, loaded when it scrolls into view. The parent keys it by
 * `src`, so another page starts loading afresh.
 */
export function SourceImage({
  src,
  alt,
  className,
  imageClassName,
}: {
  src: string
  alt: string
  className?: string
  imageClassName?: string
}) {
  const { t } = useTranslation('rag')
  const [state, setState] = useState<'loading' | 'loaded' | 'failed'>('loading')
  return (
    <div className={cn('flex flex-col gap-2', className)}>
      {state === 'loading' ? <p className="text-sm text-muted">{t('page.loading')}</p> : null}
      {state === 'failed' ? (
        <p className="flex items-start gap-1.5 text-sm text-wax">
          <CircleAlert className="mt-0.5 size-4 shrink-0" aria-hidden />
          {t('page.failed')}
        </p>
      ) : null}
      <img
        src={src}
        alt={alt}
        loading="lazy"
        decoding="async"
        onLoad={() => setState('loaded')}
        onError={() => setState('failed')}
        className={cn(
          'h-auto max-w-full rounded-sm border border-line bg-white',
          state === 'failed' && 'hidden',
          imageClassName,
        )}
      />
    </div>
  )
}
