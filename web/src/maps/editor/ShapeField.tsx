import { Minus, Move, Plus } from 'lucide-react'
import { type ReactNode, useId, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import type { AreaShape, MapView } from '@/api/maps'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { cn } from '@/lib/cn'
import {
  clampShape,
  edgeMidpoint,
  insertVertex,
  MAX_AREA_POINTS,
  MIN_AREA_POINTS,
  maxRadius,
  parseAreaShape,
  removeVertex,
  roundShape,
  shapeSignature,
  translateShape,
} from '@/maps/areaGeometry'

import { parseCoordinate, parseOffset, parseSize } from './editorModel'
import type { WriteResult } from './writes'

export interface ShapeFieldProps {
  map: MapView
  /** The area's shape as the editor shows it: a shape sent from here shows at once (a hold). */
  shape: AreaShape
  /**
   * Sends a new shape (the whole of it) and shows it until it is answered, so the next number
   * typed meanwhile builds on it; answers like every map write.
   */
  save: (body: { shape: AreaShape }) => Promise<WriteResult<MapView>>
}

/** What a typed number is checked against, and what its error says. */
interface Range {
  min: number
  max: number
}

/** A number typed into one of the fields: the field's key, and what it makes of the shape. */
type Apply = (value: number) => AreaShape | null

/**
 * An area's shape as numbers (ADR-135), in base-image pixels from the top-left corner: the
 * keyboard's way to do what the handles on the map do. A polygon's corners (one by one, added and
 * removed), a rectangle's corner and size, or a circle's centre and radius; and for every kind a
 * move by so many pixels, which stops at the image's edge. Each number is saved on Enter or when it
 * loses focus, checked first against the image and the server's shape rule. A stored shape is
 * pulled onto the image before anything is changed, as the server's rescale would. Nothing waits
 * for a save to be answered (the shape shown is already the one sent), so no control is ever
 * disabled under the keyboard's focus.
 */
export function ShapeField({ map, shape, save }: ShapeFieldProps) {
  const { t } = useTranslation('mapEditor')
  const { t: common } = useTranslation()
  const ids = { hint: useId(), error: useId(), min: useId(), move: useId() }
  const width = map.image?.width ?? 0
  const height = map.image?.height ?? 0
  const signature = shapeSignature(shape)
  const size = useMemo(() => ({ width, height }), [width, height])
  // eslint-disable-next-line react-hooks/exhaustive-deps -- keyed on the signature on purpose
  const base = useMemo(() => clampShape(shape, size), [signature, size])
  // Each field's text while it is typed; absent shows the shape's own value.
  const [drafts, setDrafts] = useState<Record<string, string>>({})
  const [error, setError] = useState<{ field: string; message: string } | null>(null)
  const [cornersOpen, setCornersOpen] = useState(false)
  // A corner's row removed with focus in it (the last one): focus goes to the remove button now
  // at its place, or the one before it.
  const corners = useRef<HTMLOListElement>(null)
  const refocus = useRef<number | null>(null)
  const count = base.kind === 'polygon' ? base.points.length : 0
  useLayoutEffect(() => {
    const at = refocus.current
    if (at === null) return
    refocus.current = null
    if (document.activeElement && document.activeElement !== document.body) return
    const buttons = corners.current?.querySelectorAll<HTMLButtonElement>('button[data-remove-corner]')
    if (buttons && buttons.length > 0) buttons[Math.min(at, buttons.length - 1)]?.focus()
  }, [count])

  const forget = (...fields: string[]) =>
    setDrafts((current) => {
      const next = { ...current }
      for (const field of fields) Reflect.deleteProperty(next, field)
      return next
    })

  /** Sends `next` (rounded), once it passes the shape rule; `field` is where an error shows. */
  const send = async (next: AreaShape | null, field: string, done: string[] = [field]) => {
    const rounded = next ? roundShape(next, size) : null
    if (!rounded || !parseAreaShape(rounded, size)) {
      setError({ field, message: common('errors.invalid_shape') })
      return
    }
    setError(null)
    if (shapeSignature(rounded) === shapeSignature(roundShape(base, size))) {
      forget(...done)
      return
    }
    const result = await save({ shape: rounded })
    if (result.ok) forget(...done)
    else setError({ field, message: result.error.message })
  }

  const rangeError = (range: Range, kind: 'position' | 'size') => {
    const max = Math.floor(range.max)
    if (range.min === 0) return t('pin.positionInvalid', { max })
    if (kind === 'size' && range.min === 1) return t('area.sizeInvalid', { max })
    return t('area.rangeInvalid', { min: Math.ceil(range.min), max })
  }

  /** Commits the typed value of `field`, if one was typed. */
  const commit = (field: string, range: Range, kind: 'position' | 'size', apply: Apply) => {
    const text = drafts[field]
    if (text === undefined) return
    const value = kind === 'size' ? parseSize(text, range.max) : parseCoordinate(text, range.max)
    if (value === undefined || value < range.min) {
      setError({ field, message: rangeError(range, kind) })
      return
    }
    void send(apply(value), field)
  }

  const number = (
    field: string,
    label: string,
    value: number,
    range: Range,
    kind: 'position' | 'size',
    apply: Apply,
  ) => (
    <NumberInput
      key={field}
      label={label}
      value={drafts[field] ?? String(Math.round(value))}
      invalid={error?.field === field}
      describedBy={error?.field === field ? ids.error : ids.hint}
      onChange={(text) => {
        setDrafts((current) => ({ ...current, [field]: text }))
        if (error?.field === field) setError(null)
      }}
      onCommit={() => commit(field, range, kind, apply)}
    />
  )

  const moveBy = () => {
    const dx = drafts.dx === undefined || drafts.dx.trim() === '' ? 0 : parseOffset(drafts.dx)
    const dy = drafts.dy === undefined || drafts.dy.trim() === '' ? 0 : parseOffset(drafts.dy)
    if (dx === undefined || dy === undefined) {
      setError({ field: dx === undefined ? 'dx' : 'dy', message: t('area.moveInvalid') })
      return
    }
    if (dx === 0 && dy === 0) return
    void send(translateShape(base, dx, dy, size), 'dx', ['dx', 'dy'])
  }

  const offset = (field: 'dx' | 'dy', label: string) => (
    <NumberInput
      key={field}
      label={label}
      value={drafts[field] ?? ''}
      invalid={error?.field === field}
      describedBy={error?.field === field ? ids.error : ids.move}
      onChange={(text) => {
        setDrafts((current) => ({ ...current, [field]: text }))
        if (error?.field === field) setError(null)
      }}
      onCommit={moveBy}
      commitOnBlur={false}
    />
  )

  let fields: ReactNode
  switch (base.kind) {
    case 'polygon': {
      const atFewest = count <= MIN_AREA_POINTS
      fields = (
        <details
          className="flex flex-col gap-2"
          onToggle={(event) => setCornersOpen(event.currentTarget.open)}
        >
          <summary className="min-h-6 cursor-pointer text-sm">{t('area.cornersAsNumbers')}</summary>
          {/* Only while open: a coastline can have hundreds of corners. */}
          {cornersOpen ? (
            <div className="mt-2 flex flex-col gap-3">
              <ol ref={corners} className="flex flex-col gap-3">
                {base.points.map((point, index) => (
                  <li key={index}>
                    <Group label={t('area.corner', { number: index + 1 })}>
                      {number(
                        `p${index}.x`,
                        t('pin.x'),
                        point.x,
                        { min: 0, max: width },
                        'position',
                        (x) => ({
                          kind: 'polygon',
                          points: base.points.map((p, at) => (at === index ? { ...p, x } : p)),
                        }),
                      )}
                      {number(
                        `p${index}.y`,
                        t('pin.y'),
                        point.y,
                        { min: 0, max: height },
                        'position',
                        (y) => ({
                          kind: 'polygon',
                          points: base.points.map((p, at) => (at === index ? { ...p, y } : p)),
                        }),
                      )}
                      <Button
                        variant="ghost"
                        size="icon"
                        className="size-10 self-end aria-disabled:opacity-50"
                        data-remove-corner
                        aria-label={t('area.removeCorner', { number: index + 1 })}
                        title={t('area.removeCorner', { number: index + 1 })}
                        aria-describedby={atFewest ? ids.min : undefined}
                        aria-disabled={atFewest || undefined}
                        onClick={() => {
                          if (atFewest) return
                          refocus.current = index
                          void send(removeVertex(base, index), `p${index}.x`, Object.keys(drafts))
                        }}
                      >
                        <Minus aria-hidden />
                      </Button>
                    </Group>
                  </li>
                ))}
              </ol>
              {atFewest ? (
                <p id={ids.min} className="text-sm text-muted">
                  {t('area.minCorners')}
                </p>
              ) : null}
              <div>
                <Button
                  variant="secondary"
                  size="sm"
                  className="aria-disabled:opacity-50"
                  aria-disabled={count >= MAX_AREA_POINTS || undefined}
                  onClick={() => {
                    if (count >= MAX_AREA_POINTS) return
                    void send(
                      insertVertex(base, count, edgeMidpoint(base, count - 1), size),
                      `p${count - 1}.x`,
                      Object.keys(drafts),
                    )
                  }}
                >
                  <Plus aria-hidden />
                  {t('area.addCorner')}
                </Button>
              </div>
            </div>
          ) : null}
        </details>
      )
      break
    }
    case 'rectangle':
      fields = (
        <>
          <Group label={t('area.topLeft')}>
            {number('x', t('pin.x'), base.x, { min: 0, max: width - base.width }, 'position', (x) => ({
              ...base,
              x,
            }))}
            {number('y', t('pin.y'), base.y, { min: 0, max: height - base.height }, 'position', (y) => ({
              ...base,
              y,
            }))}
          </Group>
          <Group label={t('area.size')}>
            {number('width', t('area.width'), base.width, { min: 1, max: width - base.x }, 'size', (w) => ({
              ...base,
              width: w,
            }))}
            {number(
              'height',
              t('area.height'),
              base.height,
              { min: 1, max: height - base.y },
              'size',
              (h) => ({
                ...base,
                height: h,
              }),
            )}
          </Group>
        </>
      )
      break
    case 'circle':
      fields = (
        <>
          <Group label={t('area.centre')}>
            {number(
              'x',
              t('pin.x'),
              base.x,
              { min: base.radius, max: width - base.radius },
              'position',
              (x) => ({ ...base, x }),
            )}
            {number(
              'y',
              t('pin.y'),
              base.y,
              { min: base.radius, max: height - base.radius },
              'position',
              (y) => ({ ...base, y }),
            )}
          </Group>
          <div className="flex flex-wrap gap-3">
            {number(
              'radius',
              t('area.radius'),
              base.radius,
              { min: 1, max: maxRadius(base, size) },
              'size',
              (radius) => ({ ...base, radius }),
            )}
          </div>
        </>
      )
      break
  }

  const editHint = {
    polygon: t('area.editHintPolygon'),
    rectangle: t('area.editHintRectangle'),
    circle: t('area.editHintCircle'),
  }[base.kind]

  return (
    <fieldset className="flex flex-col gap-3">
      <legend className="mb-1 text-sm font-medium">{t('area.shape')}</legend>
      <p id={ids.hint} className="text-sm text-muted">
        {t('area.shapeHint')} {editHint}
      </p>
      {fields}
      <Group label={t('area.moveBy')}>
        {offset('dx', t('area.moveRight'))}
        {offset('dy', t('area.moveDown'))}
        <Button variant="secondary" className="self-end" onClick={moveBy}>
          <Move aria-hidden />
          {t('area.move')}
        </Button>
      </Group>
      <p id={ids.move} className="-mt-1 text-sm text-muted">
        {t('area.moveHint')}
      </p>
      <p id={ids.error} className={cn('text-sm text-wax', !error && 'sr-only')} aria-live="polite">
        {error?.message}
      </p>
    </fieldset>
  )
}

/** A few numbers that belong together ("Top-left corner"), named for screen readers. */
function Group({ label, children }: { label: string; children: ReactNode }) {
  const id = useId()
  return (
    <div role="group" aria-labelledby={id} className="flex flex-col gap-1.5">
      <p id={id} className="text-sm">
        {label}
      </p>
      <div className="flex flex-wrap gap-3">{children}</div>
    </div>
  )
}

function NumberInput({
  label,
  value,
  invalid,
  describedBy,
  onChange,
  onCommit,
  commitOnBlur = true,
}: {
  label: string
  value: string
  invalid: boolean
  describedBy: string
  onChange: (text: string) => void
  onCommit: () => void
  commitOnBlur?: boolean
}) {
  const id = useId()
  return (
    <div className="flex flex-col gap-1">
      <label htmlFor={id} className="text-xs text-muted">
        {label}
      </label>
      <Input
        id={id}
        inputMode="decimal"
        className="w-28"
        value={value}
        aria-invalid={invalid || undefined}
        aria-describedby={describedBy}
        onChange={(event) => onChange(event.target.value)}
        onBlur={commitOnBlur ? onCommit : undefined}
        onKeyDown={(event) => {
          if (event.key === 'Enter') {
            event.preventDefault()
            onCommit()
          }
        }}
      />
    </div>
  )
}
