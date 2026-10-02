/**
 * What the editor and the renderer share about image blocks (ADR-108). Kept free of TipTap so the
 * read view can use it without loading the editor.
 */

/** How wide an image shows in the text column. */
export const IMAGE_SIZES = ['small', 'medium', 'full'] as const
export type ImageSize = (typeof IMAGE_SIZES)[number]

/** An image node's attributes, exactly as the server's allowlist takes them. */
export interface ImageAttrs {
  assetId: string
  /** Read out in place of the image; `null` marks it as decorative. */
  alt: string | null
  caption: string | null
  size: ImageSize
}

/** Alt text and captions are one line of at most this many characters (the server's limit). */
export const MAX_IMAGE_TEXT = 500

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i
const NIL = '00000000-0000-0000-0000-000000000000'

export function isAssetId(value: unknown): value is string {
  return typeof value === 'string' && UUID.test(value) && value !== NIL
}

export function isImageSize(value: unknown): value is ImageSize {
  return (IMAGE_SIZES as readonly unknown[]).includes(value)
}

/** Reads an image node's attributes, or `null` when it names no uploaded image. Blank reads as none. */
export function readImageAttrs(attrs: Record<string, unknown> | undefined): ImageAttrs | null {
  if (!attrs || !isAssetId(attrs.assetId)) return null
  const text = (value: unknown) => (typeof value === 'string' && value.trim() ? value.trim() : null)
  return {
    assetId: attrs.assetId,
    alt: text(attrs.alt),
    caption: text(attrs.caption),
    size: isImageSize(attrs.size) ? attrs.size : 'medium',
  }
}

/** The figure's width: small and medium images sit centred in the column, full ones fill it. */
export const IMAGE_SIZE_CLASS: Record<ImageSize, string> = {
  small: 'mx-auto max-w-xs',
  medium: 'mx-auto max-w-md',
  full: 'w-full',
}
