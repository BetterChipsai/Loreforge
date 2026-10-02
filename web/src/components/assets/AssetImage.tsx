import { type ReactNode, useState } from 'react'

import { type AssetVariant, assetUrl } from '@/api/assets'

/**
 * An uploaded image. The server answers 404 unless the viewer may see a use of it (ADR-107); a
 * file that doesn't load shows `fallback` (nothing by default), never a broken-image icon.
 */
export function AssetImage({
  assetId,
  alt,
  variant = 'display',
  loading = 'lazy',
  className,
  fallback = null,
}: {
  assetId: string
  /** What a screen reader reads instead; empty only for an image that adds nothing. */
  alt: string
  /** `display` in pages, `thumb` in lists and pickers. */
  variant?: AssetVariant
  /** `eager` for an image at the top of a page, which the reader sees at once. */
  loading?: 'lazy' | 'eager'
  className?: string
  fallback?: ReactNode
}) {
  // Remembered per file, so another image in the same place gets its own try.
  const [failed, setFailed] = useState<string | null>(null)
  const src = assetUrl(assetId, variant)
  if (failed === src) return fallback
  return (
    <img
      src={src}
      alt={alt}
      loading={loading}
      decoding="async"
      className={className}
      onError={() => setFailed(src)}
    />
  )
}
