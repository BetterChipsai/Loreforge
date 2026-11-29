import { useQuery, useQueryClient } from '@tanstack/react-query'
import { ImageUp, LoaderCircle, Trash2 } from 'lucide-react'
import { type ChangeEvent, type FormEvent, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { IMAGE_TYPES, isImageFile } from '@/api/assets'
import { ApiRequestError } from '@/api/client'
import {
  createLayer,
  deleteLayer,
  type LayerKind,
  type LayerView,
  mapImageUrl,
  mapQuery,
  type MapView,
  orderLayers,
  updateLayer,
  uploadLayerImage,
} from '@/api/maps'
import type { User } from '@/api/users'
import { usePlayers } from '@/api/users'
import { useViewerScope } from '@/api/viewer'
import { MoveButtons } from '@/components/MoveButtons'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { DM_ONLY } from '@/lib/audience'
import { useErrorMessage } from '@/lib/errors'
import { useFocusOnError } from '@/lib/useFocusOnError'

import type { MapPanelProps } from './contracts'
import {
  type LatestMap,
  type MapWrites,
  useDebounced,
  useLatestMap,
  useMapWrites,
  usePendingValue,
} from './hooks'
import { areasOnFloor, layerProcessing, moved, opacityPercent, pinsOnFloor, POLL_MS } from './logic'
import { InlineError, NameField, PanelHeading, PartAudience } from './parts'

/** How long the opacity slider may rest before its value is saved. */
const OPACITY_MS = 400

const KINDS: LayerKind[] = ['floor', 'overlay']

/**
 * Floors and overlays (SPEC §8), in order: floors are alternatives to the base image, overlays lie
 * on top of it. Each gets its own image (processed in the background; the map is read again until
 * it's ready), an audience that narrows its pins, whether it's on when the map opens, and (for
 * overlays) an opacity. New layers are DM-only (INV-6).
 */
export function LayersPanel({ map, onChanged }: MapPanelProps) {
  const { t } = useTranslation('mapSettings')
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const { players, names } = usePlayers(scope.isDm)
  const toMessage = useErrorMessage()
  const { latest, changed } = useLatestMap(map, onChanged)
  const writes = useMapWrites(changed)
  const debounced = useDebounced(OPACITY_MS)
  const headingId = useId()
  const [deleting, setDeleting] = useState<LayerView | null>(null)
  const [deleteError, setDeleteError] = useState<unknown>(null)
  const [deletePending, setDeletePending] = useState(false)
  const [uploading, setUploading] = useState<ReadonlySet<string>>(new Set())
  const [uploadErrors, setUploadErrors] = useState<ReadonlyMap<string, unknown>>(new Map())
  const sectionRef = useRef<HTMLElement>(null)
  const afterDelete = useRef<HTMLElement | null>(null)

  // While an image is being processed, the map is read again until it's ready or has failed. The
  // answer lands in the same cache entry the editor shows.
  const processing = layerProcessing(map)
  useQuery({
    ...mapQuery(scope, map.id),
    enabled: processing,
    refetchInterval: processing ? POLL_MS : false,
  })

  const layers = map.layers ?? []

  const move = (layer: LayerView, step: -1 | 1) => {
    // Floors move among floors and overlays among overlays; the order holds every layer. It is
    // worked out when the write's turn comes, from the order the moves before it left.
    void writes.run(async () => {
      const current = latest.current.layers ?? []
      const kindOf = new Map(current.map((other) => [other.id, other.kind]))
      const ids = current.map((other) => other.id)
      const order = moved(ids, layer.id, step, (other) => kindOf.get(other) === layer.kind)
      return order ? orderLayers(map.id, order) : null
    }, layer.id)
  }

  /**
   * Uploads run beside the other writes rather than in their queue: a large image may take a
   * while, and renaming or revealing meanwhile shouldn't wait for it.
   */
  const upload = async (layer: LayerView, file: File) => {
    setUploading((current) => new Set(current).add(layer.id))
    setUploadErrors((current) => new Map([...current].filter(([id]) => id !== layer.id)))
    try {
      await uploadLayerImage(layer.id, file)
      // The upload answers with the image being processed; the map now lists it as pending.
      changed(await queryClient.fetchQuery({ ...mapQuery(scope, map.id), staleTime: 0 }))
    } catch (error) {
      setUploadErrors((current) => new Map(current).set(layer.id, error))
    } finally {
      setUploading((current) => new Set([...current].filter((id) => id !== layer.id)))
    }
  }

  const confirmDelete = async () => {
    if (!deleting) return
    setDeletePending(true)
    setDeleteError(null)
    try {
      const view = await deleteLayer(deleting.id)
      changed(view)
      afterDelete.current = sectionRef.current
      setDeleting(null)
    } catch (error) {
      setDeleteError(error)
    } finally {
      setDeletePending(false)
    }
  }

  const deletePins = deleting ? pinsOnFloor(map, deleting) : 0
  const deleteAreas = deleting ? areasOnFloor(map, deleting) : 0
  const deleteBody = !deleting
    ? ''
    : deleting.kind === 'overlay'
      ? t('layers.deleteOverlayBody')
      : deletePins > 0 && deleteAreas > 0
        ? t('layers.deleteFloorParts', {
            pins: t('groups.pins', { count: deletePins }),
            areas: t('groups.areas', { count: deleteAreas }),
          })
        : deletePins > 0
          ? t('layers.deleteFloorPins', { count: deletePins })
          : deleteAreas > 0
            ? t('layers.deleteFloorAreas', { count: deleteAreas })
            : t('layers.deleteFloorBody')

  return (
    <section
      ref={sectionRef}
      tabIndex={-1}
      aria-labelledby={headingId}
      className="flex flex-col gap-4 focus:outline-none"
    >
      <PanelHeading id={headingId}>{t('layers.title')}</PanelHeading>
      <p className="text-sm text-muted">{t('layers.intro')}</p>
      {layers.length === 0 ? (
        <p className="text-sm text-muted">{t('layers.empty')}</p>
      ) : (
        KINDS.map((kind) => {
          const list = layers.filter((layer) => layer.kind === kind)
          return (
            <section key={kind} aria-labelledby={`${headingId}-${kind}`} className="flex flex-col gap-2">
              <h3 id={`${headingId}-${kind}`} className="text-sm font-medium text-muted">
                {t(kind === 'floor' ? 'layers.floors' : 'layers.overlays')}
              </h3>
              {kind === 'floor' && list.length > 0 ? (
                <OpeningFloor map={map} latest={latest} changed={changed} writes={writes} />
              ) : null}
              {list.length === 0 ? (
                <p className="text-sm text-muted">
                  {t(kind === 'floor' ? 'layers.noFloors' : 'layers.noOverlays')}
                </p>
              ) : (
                <ul className="flex flex-col gap-3">
                  {list.map((layer, index) => (
                    <LayerRow
                      key={layer.id}
                      layer={layer}
                      index={index}
                      count={list.length}
                      players={players}
                      names={names}
                      writes={writes}
                      debounced={debounced}
                      uploading={uploading.has(layer.id)}
                      uploadError={uploadErrors.get(layer.id)}
                      onUpload={(file) => void upload(layer, file)}
                      onMove={(step) => move(layer, step)}
                      onDelete={() => {
                        setDeleteError(null)
                        afterDelete.current = null
                        setDeleting(layer)
                      }}
                    />
                  ))}
                </ul>
              )}
            </section>
          )
        })
      )}
      <AddLayer mapId={map.id} writes={writes} />
      <ConfirmDialog
        open={deleting !== null}
        onOpenChange={(open) => {
          if (!open) setDeleting(null)
        }}
        title={t('layers.deleteTitle', { name: deleting?.name ?? '' })}
        description={deleteBody}
        confirmLabel={t('delete', { name: deleting?.name ?? '' })}
        pending={deletePending}
        error={deleteError ? toMessage(deleteError).message : undefined}
        returnFocusTo={afterDelete}
        onConfirm={() => void confirmDelete()}
      />
    </section>
  )
}

function LayerRow({
  layer,
  index,
  count,
  players,
  names,
  writes,
  debounced,
  uploading,
  uploadError,
  onUpload,
  onMove,
  onDelete,
}: {
  layer: LayerView
  /** Where the layer is among the floors or the overlays, and how many there are. */
  index: number
  count: number
  players: User[]
  names: Map<string, string>
  writes: MapWrites
  debounced: (key: string, fn: () => void) => void
  uploading: boolean
  /** Why the last upload was refused (too large, not an image…). */
  uploadError: unknown
  onUpload: (file: File) => void
  onMove: (step: -1 | 1) => void
  onDelete: () => void
}) {
  const { t } = useTranslation('mapSettings')
  const { t: common } = useTranslation()
  const toMessage = useErrorMessage()
  const ids = { opacity: useId(), hint: useId() }
  const fileInput = useRef<HTMLInputElement>(null)
  const defaultOn = usePendingValue(layer.defaultOn)
  const opacity = usePendingValue(opacityPercent(layer.opacity))
  const [refused, setRefused] = useState(false)
  const failure = writes.failure?.where === layer.id ? toMessage(writes.failure.error) : undefined
  const pending = layer.dm?.pendingImage
  const processing = pending?.status === 'processing'
  const image = layer.image
  const step = uploading ? t('layers.uploading') : processing ? t('layers.processing') : ''

  /** Saves a change; if it fails, the control shows the saved value again. */
  const save = (change: Parameters<typeof updateLayer>[1], undo: () => void) =>
    void writes
      .run(() => updateLayer(layer.id, change), layer.id)
      .then((view) => {
        if (!view) undo()
      })

  const onFile = (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0]
    // Cleared, so choosing the same file again (after an error) uploads it again.
    event.target.value = ''
    if (!file) return
    // The server checks the bytes themselves; an unnamed type is left to it.
    const wrongType = file.type !== '' && !isImageFile(file)
    setRefused(wrongType)
    if (!wrongType) onUpload(file)
  }

  const uploadLabel = image
    ? t('layers.replaceLabel', { name: layer.name })
    : t('layers.uploadLabel', { name: layer.name })

  return (
    <li className="flex flex-col gap-3 rounded-sm border border-line p-3">
      <div className="flex items-end gap-2">
        <div className="min-w-0 flex-1">
          <NameField
            label={t('name')}
            accessibleName={t('nameOf', { name: layer.name })}
            value={layer.name}
            error={failure?.field === 'name' ? failure.message : undefined}
            onSave={(name) => save({ name }, () => undefined)}
          />
        </div>
        <MoveButtons name={layer.name} index={index} count={count} onMove={onMove} />
        <Button
          variant="ghost"
          size="icon"
          className="size-8"
          aria-label={t('delete', { name: layer.name })}
          title={t('delete', { name: layer.name })}
          onClick={onDelete}
        >
          <Trash2 aria-hidden />
        </Button>
      </div>

      <div className="flex items-start gap-3">
        {image ? (
          <img
            src={mapImageUrl(image.id, 'thumb')}
            alt=""
            className="h-14 w-20 shrink-0 rounded-sm border border-line object-cover"
          />
        ) : null}
        <div className="flex min-w-0 flex-col gap-1.5 text-sm">
          <p className="text-muted">
            {image
              ? t('layers.imageSize', { width: image.width, height: image.height })
              : t('layers.noImageYet')}
          </p>
          {/* Announces the step, not every percent (the bar carries those). */}
          <p aria-live="polite" className="sr-only">
            {step}
          </p>
          {step ? (
            <p aria-hidden className="flex items-center gap-1.5 text-muted">
              <LoaderCircle className="size-4 animate-spin" />
              {step}
            </p>
          ) : null}
          {processing && !uploading ? (
            <div className="flex items-center gap-2">
              <progress
                className="h-1.5 w-full accent-[var(--verdigris)]"
                max={100}
                value={pending.progress ?? 0}
                aria-label={t('layers.processing')}
              />
              <span className="shrink-0 font-mono text-xs text-muted tabular-nums">
                {t('layers.progress', { progress: pending.progress ?? 0 })}
              </span>
            </div>
          ) : null}
          {pending?.status === 'failed' && !uploading ? (
            <InlineError>
              {t('layers.failed', {
                // The job's error code, localized like any request's (unknown codes read generically).
                reason: toMessage(new ApiRequestError(422, pending.error ?? 'unknown', '')).message,
              })}
            </InlineError>
          ) : null}
          {refused ? <InlineError>{common('errors.unsupported_image')}</InlineError> : null}
          {uploadError && !uploading ? <InlineError>{toMessage(uploadError).message}</InlineError> : null}
        </div>
      </div>
      <div className="flex flex-col gap-1">
        <Button
          variant="secondary"
          size="sm"
          className="self-start"
          aria-label={uploadLabel}
          aria-describedby={ids.hint}
          disabled={uploading}
          onClick={() => fileInput.current?.click()}
        >
          <ImageUp aria-hidden />
          {image ? t('layers.replace') : t('layers.upload')}
        </Button>
        <p id={ids.hint} className="text-xs text-muted">
          {t('layers.uploadHint')}
        </p>
        {/* Opened by the button above, since a file input can't be styled as a button. */}
        <input
          ref={fileInput}
          type="file"
          accept={IMAGE_TYPES.join(',')}
          aria-label={t('layers.uploadFile', { name: layer.name })}
          className="hidden"
          tabIndex={-1}
          onChange={onFile}
        />
      </div>

      {/* Overlays are each on or off; the opening floor is one choice for all floors (above). */}
      {layer.kind === 'overlay' ? (
        <label className="inline-flex items-center gap-2 text-sm">
          <input
            type="checkbox"
            className="size-4 accent-[var(--verdigris)]"
            checked={defaultOn.value}
            onChange={(event) => {
              const next = event.target.checked
              defaultOn.choose(next)
              save({ defaultOn: next }, defaultOn.clear)
            }}
          />
          {t('layers.defaultOnOverlay')}
        </label>
      ) : null}

      {layer.kind === 'overlay' ? (
        <div className="flex flex-col gap-1">
          <div className="flex items-center justify-between gap-2">
            <label htmlFor={ids.opacity} className="text-sm font-medium">
              {t('layers.opacity')}
            </label>
            <output htmlFor={ids.opacity} className="font-mono text-sm tabular-nums">
              {t('layers.opacityValue', { value: opacity.value })}
            </output>
          </div>
          <input
            id={ids.opacity}
            type="range"
            min={0}
            max={100}
            step={5}
            value={opacity.value}
            aria-valuetext={t('layers.opacityValue', { value: opacity.value })}
            className="h-6 w-full accent-[var(--verdigris)]"
            onChange={(event) => {
              const next = Number(event.target.value)
              opacity.choose(next)
              debounced(`${layer.id}:opacity`, () => save({ opacity: next / 100 }, opacity.clear))
            }}
          />
        </div>
      ) : null}

      {layer.dm ? (
        <PartAudience
          audience={layer.dm.audience}
          effective={layer.dm.effectiveAudience}
          names={names}
          players={players}
          legend={t('audienceOf', { name: layer.name })}
          pending={writes.saving}
          onReveal={(audience) => save({ audience }, () => undefined)}
        />
      ) : null}
      {failure && failure.field !== 'name' ? <InlineError>{failure.message}</InlineError> : null}
    </li>
  )
}

/**
 * Which floor the map opens on: the base image or one floor (SPEC §8: floors are alternatives), so
 * one choice rather than a box per floor. Choosing a floor turns any other one off first and then
 * the chosen one on, so a failure part-way leaves no floor on rather than two.
 */
function OpeningFloor({
  map,
  latest,
  changed,
  writes,
}: {
  map: MapView
  latest: LatestMap['latest']
  changed: LatestMap['changed']
  writes: MapWrites
}) {
  const { t } = useTranslation('mapSettings')
  const { t: maps } = useTranslation('maps')
  const toMessage = useErrorMessage()
  const name = useId()
  const floors = (map.layers ?? []).filter((layer) => layer.kind === 'floor')
  // As the viewer decides: the first floor marked (maps saved before this was one choice may
  // have several).
  const opening = usePendingValue<string | null>(floors.find((floor) => floor.defaultOn)?.id ?? null)
  const failure = writes.failure?.where === 'opening' ? toMessage(writes.failure.error) : undefined

  const choose = (floorId: string | null) => {
    opening.choose(floorId)
    void writes
      .run(async () => {
        // Worked out when its turn comes, from the floors as the writes before it left them.
        const current = (latest.current.layers ?? []).filter((layer) => layer.kind === 'floor')
        const steps: { id: string; defaultOn: boolean }[] = [
          ...current
            .filter((floor) => floor.defaultOn && floor.id !== floorId)
            .map((floor) => ({ id: floor.id, defaultOn: false })),
          ...current
            .filter((floor) => floor.id === floorId && !floor.defaultOn)
            .map((floor) => ({ id: floor.id, defaultOn: true })),
        ]
        let view: MapView | null = null
        for (const step of steps) {
          // Each reply reaches the cache before the next write, so a failure keeps what was done.
          if (view) changed(view)
          view = await updateLayer(step.id, { defaultOn: step.defaultOn })
        }
        return view
      }, 'opening')
      .then((view) => {
        if (!view) opening.clear()
      })
  }

  const options: { id: string | null; label: string }[] = [
    { id: null, label: map.baseLabel ?? maps('baseLabel') },
    ...floors.map((floor) => ({ id: floor.id, label: floor.name })),
  ]
  return (
    <fieldset className="flex flex-col gap-1.5">
      <legend className="mb-1 text-sm font-medium">{t('layers.opensOn')}</legend>
      <div className="flex flex-wrap gap-x-4 gap-y-2">
        {options.map((option) => (
          <label key={option.id ?? ''} className="inline-flex min-h-6 items-center gap-2 text-sm">
            <input
              type="radio"
              name={name}
              className="size-4 accent-[var(--verdigris)]"
              checked={opening.value === option.id}
              onChange={() => choose(option.id)}
            />
            {option.label}
          </label>
        ))}
      </div>
      {failure ? <InlineError>{failure.message}</InlineError> : null}
    </fieldset>
  )
}

/** Adds a floor or overlay: DM-only until revealed (INV-6); its image is uploaded next. */
function AddLayer({ mapId, writes }: { mapId: string; writes: MapWrites }) {
  const { t } = useTranslation('mapSettings')
  const { t: maps } = useTranslation('maps')
  const toMessage = useErrorMessage()
  const headingId = useId()
  const radioName = useId()
  const [kind, setKind] = useState<LayerKind>('floor')
  const [name, setName] = useState('')
  // A new object per blank attempt, so focus moves to the name each time.
  const [blank, setBlank] = useState<object | null>(null)
  const [added, setAdded] = useState('')
  const addFailure = writes.failure?.where === 'add' ? writes.failure : null
  const failure = addFailure ? toMessage(addFailure.error) : undefined
  const formRef = useFocusOnError(blank ?? addFailure)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (!name.trim()) {
      setBlank({})
      return
    }
    setBlank(null)
    const sent = name
    void writes
      .run(async () => (await createLayer(mapId, { kind, name: sent, audience: DM_ONLY })).map, 'add')
      .then((view) => {
        if (!view) return
        setName('')
        setAdded(t('layers.added', { name: sent }))
      })
  }

  return (
    <form
      ref={formRef}
      onSubmit={submit}
      aria-labelledby={headingId}
      noValidate
      className="flex flex-col gap-3 border-t border-line pt-4"
    >
      <h3 id={headingId} className="text-sm font-medium">
        {t('layers.add')}
      </h3>
      {failure && failure.field !== 'name' ? <Alert tone="error">{failure.message}</Alert> : null}
      <fieldset className="flex flex-col gap-1.5">
        <legend className="mb-1 text-sm font-medium">{t('layers.kind')}</legend>
        <div className="flex flex-wrap gap-x-4 gap-y-2">
          {KINDS.map((option) => (
            <label key={option} className="inline-flex items-center gap-2 text-sm">
              <input
                type="radio"
                name={radioName}
                className="size-4 accent-[var(--verdigris)]"
                checked={kind === option}
                onChange={() => setKind(option)}
              />
              {maps(`layerKinds.${option}`)}
            </label>
          ))}
        </div>
      </fieldset>
      <Field
        label={t('name')}
        error={blank ? t('layers.nameRequired') : failure?.field === 'name' ? failure.message : undefined}
      >
        <Input
          className="h-9"
          value={name}
          maxLength={100}
          placeholder={t(kind === 'floor' ? 'layers.namePlaceholderFloor' : 'layers.namePlaceholderOverlay')}
          onChange={(event) => {
            setName(event.target.value)
            setAdded('')
          }}
        />
      </Field>
      <p className="text-xs text-muted">{t('layers.addNote')}</p>
      <div className="flex flex-wrap items-center gap-3">
        <Button type="submit" variant="secondary" size="sm" disabled={writes.saving}>
          {t('layers.addButton')}
        </Button>
        <p role="status" className="text-sm text-muted">
          {added}
        </p>
      </div>
    </form>
  )
}
