import { ImageIcon, ImagePlus, X } from 'lucide-react'
import { useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import type { PageKind } from '@/kinds/meta'

import { AssetImage } from './AssetImage'
import { ImagePicker } from './ImagePicker'

/** A page's image as the editor holds it: the alt text as typed (blank sends none). */
export interface PageImageDraft {
  assetId: string
  alt: string
}

/**
 * A page's one image (ADR-105): a portrait for characters, a cover for other kinds. It has no
 * audience of its own, so the field says who sees it. Choosing comes from the image library.
 */
export function PageImageField({
  kind,
  title,
  value,
  error,
  onChange,
}: {
  kind: PageKind
  /** The page's title, read in place of an image without a description. */
  title: string
  value: PageImageDraft | null
  error?: string | undefined
  onChange: (value: PageImageDraft | null) => void
}) {
  const { t } = useTranslation('assets')
  const hintId = useId()
  const [picking, setPicking] = useState(false)
  const chooseButton = useRef<HTMLButtonElement>(null)

  return (
    <fieldset className="flex flex-col gap-3" aria-describedby={hintId}>
      <legend className="mb-1 text-sm font-medium">
        {kind === 'character' ? t('pageImage.portrait') : t('pageImage.cover')}
      </legend>
      <p id={hintId} className="text-sm text-muted">
        {t('pageImage.visibility')}
      </p>
      <div className="flex flex-col gap-4 sm:flex-row sm:items-start">
        <div className="flex size-32 shrink-0 items-center justify-center overflow-hidden rounded-sm border border-line bg-surface">
          {value ? (
            <AssetImage
              assetId={value.assetId}
              variant="thumb"
              alt={value.alt.trim() || title}
              className="max-h-full max-w-full object-contain"
              fallback={
                <span className="p-2 text-center text-xs text-muted">{t('pageImage.unavailable')}</span>
              }
            />
          ) : (
            <span className="flex flex-col items-center gap-1 p-2 text-center text-xs text-muted">
              <ImageIcon className="size-5" aria-hidden />
              {t('pageImage.none')}
            </span>
          )}
        </div>
        <div className="flex min-w-0 flex-1 flex-col gap-3">
          <div className="flex flex-wrap gap-2">
            <Button ref={chooseButton} size="sm" onClick={() => setPicking(true)}>
              <ImagePlus aria-hidden />
              {value ? t('pageImage.change') : t('pageImage.choose')}
            </Button>
            {value ? (
              <Button
                size="sm"
                onClick={() => {
                  onChange(null)
                  // The button goes away with the image; keep focus in the field.
                  chooseButton.current?.focus()
                }}
              >
                <X aria-hidden />
                {t('pageImage.remove')}
              </Button>
            ) : null}
          </div>
          {value ? (
            <Field label={t('pageImage.alt')} hint={t('pageImage.altHint')} error={error}>
              <Input
                value={value.alt}
                maxLength={500}
                onChange={(event) => onChange({ ...value, alt: event.target.value })}
              />
            </Field>
          ) : error ? (
            <p role="alert" className="text-sm text-wax">
              {error}
            </p>
          ) : null}
        </div>
      </div>
      {picking ? (
        <ImagePicker
          selectedId={value?.assetId}
          // A description fits one image: another image starts without one.
          onSelect={(asset) =>
            onChange({ assetId: asset.id, alt: asset.id === value?.assetId ? value.alt : '' })
          }
          onClose={() => setPicking(false)}
          returnFocusTo={chooseButton}
        />
      ) : null}
    </fieldset>
  )
}
