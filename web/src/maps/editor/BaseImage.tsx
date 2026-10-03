import { useMutation, useQueryClient } from '@tanstack/react-query'
import { ImageUp, LoaderCircle } from 'lucide-react'
import { type ChangeEvent, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { IMAGE_TYPES, isImageFile } from '@/api/assets'
import { ApiRequestError } from '@/api/client'
import { mapChanged, mapKeys, type MapView, uploadMapImage } from '@/api/maps'
import type { ViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/cn'
import { useErrorMessage } from '@/lib/errors'

import type { SaveState } from './writes'

/**
 * The map's base image (SPEC §8): upload the first one, or replace it. A new image is processed in
 * the background (tiles for large ones); while it is, the editor polls the map and shows its
 * progress. The map keeps its current image until the new one is ready, and the server keeps the
 * pins at their relative positions.
 */
export function BaseImage({
  map,
  scope,
  announce,
}: {
  map: MapView
  scope: ViewerScope
  announce: (state: SaveState) => void
}) {
  const { t } = useTranslation('mapEditor')
  const { t: common } = useTranslation()
  const toMessage = useErrorMessage()
  const queryClient = useQueryClient()
  const ids = { hint: useId(), progress: useId(), title: useId() }
  const fileInput = useRef<HTMLInputElement>(null)
  // A file the browser already names as something other than an image the server takes.
  const [refused, setRefused] = useState(false)

  const upload = useMutation({
    mutationFn: (file: File) => uploadMapImage(map.id, file),
    // The answer belongs to the viewer the upload was sent as, never to one switched to meanwhile.
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (pending, _file, { sentAs }) => {
      // Show the progress at once; the map query then polls until the image is ready.
      queryClient.setQueryData<MapView>(mapKeys.map(sentAs, map.id), (current) =>
        current?.dm ? { ...current, dm: { ...current.dm, pendingImage: pending } } : current,
      )
      mapChanged(queryClient, sentAs)
      announce({ kind: 'saved', message: t('status.imageUploaded') })
    },
  })

  const onFile = (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0]
    // Cleared, so choosing the same file again (after an error) uploads it again.
    event.target.value = ''
    if (!file) return
    // The server checks the bytes themselves; a file without a type is left to it.
    const wrongType = file.type !== '' && !isImageFile(file)
    setRefused(wrongType)
    upload.reset()
    if (!wrongType) upload.mutate(file)
  }

  const pending = map.dm?.pendingImage
  const processing = pending?.status === 'processing'
  const percent = Math.min(100, Math.max(0, pending?.progress ?? 0))
  const failure =
    pending?.status === 'failed'
      ? toMessage(new ApiRequestError(422, pending.error ?? 'unknown', '')).message
      : undefined
  const uploadError = refused
    ? common('errors.unsupported_image')
    : upload.error
      ? toMessage(upload.error).message
      : undefined
  const busy = upload.isPending || processing
  const hasImage = map.image !== undefined && map.image !== null

  const button = (
    // Not `disabled` while busy: the focused button would drop focus.
    <Button
      variant={hasImage ? 'secondary' : 'primary'}
      size={hasImage ? 'sm' : 'md'}
      className="aria-disabled:opacity-50"
      aria-disabled={busy || undefined}
      aria-describedby={ids.hint}
      onClick={() => {
        if (!busy) fileInput.current?.click()
      }}
    >
      {upload.isPending ? <LoaderCircle className="animate-spin" aria-hidden /> : <ImageUp aria-hidden />}
      {upload.isPending ? t('image.uploading') : hasImage ? t('image.replace') : t('image.upload')}
    </Button>
  )

  const status = (
    <>
      {processing ? (
        <div className="flex w-full max-w-sm flex-col gap-1">
          <label htmlFor={ids.progress} className="text-sm">
            {t('image.processing', { percent })}
          </label>
          <progress
            id={ids.progress}
            max={100}
            value={percent}
            className={cn(
              'h-2 w-full appearance-none overflow-hidden rounded-sm bg-line',
              '[&::-moz-progress-bar]:bg-verdigris [&::-webkit-progress-bar]:bg-line [&::-webkit-progress-value]:bg-verdigris',
            )}
          />
        </div>
      ) : null}
      {failure ? <Alert tone="error">{t('image.failed', { reason: failure })}</Alert> : null}
      {uploadError ? <Alert tone="error">{uploadError}</Alert> : null}
    </>
  )

  const input = (
    // Opened by the button, since a file input can't be styled as one.
    <input
      ref={fileInput}
      type="file"
      accept={IMAGE_TYPES.join(',')}
      aria-label={t('image.file')}
      className="hidden"
      tabIndex={-1}
      onChange={onFile}
    />
  )

  if (!hasImage) {
    return (
      <section
        aria-labelledby={ids.title}
        className="flex flex-col items-start gap-3 rounded-sm border border-dashed border-line-strong p-6"
      >
        <h2 id={ids.title} className="font-serif text-lg font-semibold">
          {t('image.emptyTitle')}
        </h2>
        <p className="text-sm text-muted">{t('image.empty')}</p>
        {button}
        <p id={ids.hint} className="text-sm text-muted">
          {t('image.hint')}
        </p>
        {status}
        {input}
      </section>
    )
  }

  return (
    <div className="flex flex-col items-start gap-2">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        {button}
        <p id={ids.hint} className="text-sm text-muted">
          {t('image.replaceHint')}
        </p>
      </div>
      {status}
      {input}
    </div>
  )
}
