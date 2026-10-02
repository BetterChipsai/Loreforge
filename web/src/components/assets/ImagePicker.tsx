import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Check, LoaderCircle, Upload } from 'lucide-react'
import { type ChangeEvent, type RefObject, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  assetLibraryQuery,
  assetsChanged,
  type AssetView,
  IMAGE_TYPES,
  isImageFile,
  uploadAsset,
} from '@/api/assets'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent } from '@/components/ui/dialog'
import { cn } from '@/lib/cn'
import { useErrorMessage } from '@/lib/errors'

import { AssetImage } from './AssetImage'

/**
 * The DM's image library (ADR-106): every uploaded image, newest first, as thumbnails named by
 * their files, plus an upload. Choosing an image, or uploading one, hands it to `onSelect` and
 * closes the picker.
 */
export function ImagePicker({
  selectedId,
  onSelect,
  onClose,
  returnFocusTo,
}: {
  /** The image in use now, marked in the grid. */
  selectedId?: string | undefined
  onSelect: (asset: AssetView) => void
  onClose: () => void
  returnFocusTo?: RefObject<HTMLElement | null>
}) {
  const { t } = useTranslation('assets')
  const { t: common } = useTranslation()
  const toMessage = useErrorMessage()
  const queryClient = useQueryClient()
  const scope = useViewerScope()
  const ids = { library: useId(), hint: useId() }
  const fileInput = useRef<HTMLInputElement>(null)
  const library = useQuery(assetLibraryQuery(scope))
  /** A file the browser already names as something other than an image we take. */
  const [refused, setRefused] = useState(false)

  const choose = (asset: AssetView) => {
    onSelect(asset)
    onClose()
  }

  // The library learns of every upload; only a picker still open chooses it (TanStack drops the
  // callbacks given to `mutate` once it's gone), as closing it reads as cancel.
  const upload = useMutation({
    mutationFn: (file: File) => uploadAsset(file),
    onSuccess: () => assetsChanged(queryClient, scope),
  })

  const onFile = (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0]
    // Clear the input, so choosing the same file again (after an error) uploads it again.
    event.target.value = ''
    if (!file) return
    // The server checks the bytes themselves; an unnamed type is left to it.
    const wrongType = file.type !== '' && !isImageFile(file)
    setRefused(wrongType)
    upload.reset()
    if (!wrongType) upload.mutate(file, { onSuccess: choose })
  }

  const error = refused
    ? common('errors.unsupported_image')
    : upload.error
      ? toMessage(upload.error).message
      : undefined
  const assets = library.data ?? []
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent
        title={t('picker.title')}
        description={t('picker.description')}
        {...(returnFocusTo ? { returnFocusTo } : {})}
      >
        <div className="flex flex-col gap-4">
          <div className="flex flex-col items-start gap-1.5">
            {/* Not `disabled` while uploading: the focused button would drop focus out of the dialog. */}
            <Button
              variant="primary"
              size="sm"
              className="aria-disabled:opacity-50"
              aria-disabled={upload.isPending || undefined}
              aria-describedby={ids.hint}
              onClick={() => {
                if (!upload.isPending) fileInput.current?.click()
              }}
            >
              {upload.isPending ? (
                <LoaderCircle className="animate-spin" aria-hidden />
              ) : (
                <Upload aria-hidden />
              )}
              {upload.isPending ? t('picker.uploading') : t('picker.upload')}
            </Button>
            <p id={ids.hint} className="text-sm text-muted">
              {t('picker.uploadHint')}
            </p>
            <p role="status" className="sr-only">
              {upload.isPending ? t('picker.uploading') : ''}
            </p>
            {/* Opened by the button above, since a file input can't be styled as a button. */}
            <input
              ref={fileInput}
              type="file"
              accept={IMAGE_TYPES.join(',')}
              aria-label={t('picker.uploadFile')}
              className="hidden"
              tabIndex={-1}
              onChange={onFile}
            />
          </div>
          {error ? <Alert tone="error">{error}</Alert> : null}

          <section aria-labelledby={ids.library} className="flex flex-col gap-2">
            <h3 id={ids.library} className="text-sm font-medium">
              {t('picker.library')}
            </h3>
            {library.isPending ? (
              <p className="text-sm text-muted">{common('common.loading')}</p>
            ) : library.error ? (
              <Alert tone="error">{toMessage(library.error).message}</Alert>
            ) : assets.length === 0 ? (
              <p className="text-sm text-muted">{t('picker.empty')}</p>
            ) : (
              // Room around the buttons, so focus rings show inside the scrolling list.
              <ul className="grid max-h-[50vh] grid-cols-2 gap-2 overflow-y-auto p-1 sm:grid-cols-3">
                {assets.map((asset) => {
                  const selected = asset.id === selectedId
                  return (
                    <li key={asset.id}>
                      <button
                        type="button"
                        aria-current={selected ? 'true' : undefined}
                        disabled={upload.isPending}
                        className={cn(
                          'flex w-full flex-col gap-1 rounded-sm border p-1.5 text-left text-xs hover:bg-ink/6 disabled:opacity-50',
                          selected ? 'border-verdigris' : 'border-line',
                        )}
                        onClick={() => choose(asset)}
                      >
                        <span className="relative flex aspect-square w-full items-center justify-center overflow-hidden rounded-sm bg-bg">
                          {/* The file name labels the button; the thumbnail adds nothing to read. */}
                          <AssetImage
                            assetId={asset.id}
                            variant="thumb"
                            alt=""
                            className="max-h-full max-w-full object-contain"
                          />
                          {selected ? (
                            <span className="absolute top-1 right-1 rounded-full bg-verdigris p-0.5 text-on-ink">
                              <Check className="size-3" aria-hidden />
                            </span>
                          ) : null}
                        </span>
                        <span className="truncate">{asset.filename}</span>
                      </button>
                    </li>
                  )
                })}
              </ul>
            )}
          </section>
        </div>
      </DialogContent>
    </Dialog>
  )
}
