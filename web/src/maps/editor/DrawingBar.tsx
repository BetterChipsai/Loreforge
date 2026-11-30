import { Check, Crosshair, Undo2, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { Button } from '@/components/ui/button'
import { cn } from '@/lib/cn'
import { MAX_AREA_POINTS } from '@/maps/areaGeometry'

import { canFinish, type Draft, type DrawEvent, instructions, type Refusal, refusalKey } from './drawing'

export interface DrawingBarProps {
  /** The shape being drawn; `null` with the pin tool, when the bar says only `hint`. */
  draft: Draft | null
  /** What the map is for with the pin tool. */
  hint: string
  /** The finished shape is being created: the draft waits, and can't be dropped any more. */
  busy: boolean
  refusal: Refusal | null
  /** How many steps were refused so far: the same refusal again is said again. */
  refusals: number
  /** The ids of what to do next and of the keys, which also describe the map while drawing. */
  ids: { instructions: string; keys: string }
  /** Places a point at the map's centre, where the cross is. */
  onPlaceCentre: () => void
  onDraw: (event: DrawEvent) => void
}

/**
 * Under the map: with the pin tool, what the map is for; with a shape tool (ADR-135), what to do
 * next and buttons for every step, so a shape can be drawn without a pointer (move the map, then
 * place points at the cross in its centre). One live region throughout, so the first instruction
 * is said as the tool is chosen. "Finish shape" is there for polygons, and for a rectangle or circle
 * whose area couldn't be created, to try again. A button that can't act now says so
 * (`aria-disabled`) and keeps focus, rather than dropping it to the page.
 */
export function DrawingBar({
  draft,
  hint,
  busy,
  refusal,
  refusals,
  ids,
  onPlaceCentre,
  onDraw,
}: DrawingBarProps) {
  return (
    <div className={cn('flex flex-col gap-2', draft && 'rounded-sm border border-line bg-surface p-3')}>
      <p id={ids.instructions} aria-live="polite" className={cn('text-sm', !draft && 'text-muted')}>
        {draft ? <Instructions draft={draft} refusal={refusal} refusals={refusals} /> : hint}
      </p>
      {draft ? (
        <Controls draft={draft} busy={busy} keysId={ids.keys} onPlaceCentre={onPlaceCentre} onDraw={onDraw} />
      ) : null}
    </div>
  )
}

function Instructions({
  draft,
  refusal,
  refusals,
}: {
  draft: Draft
  refusal: Refusal | null
  refusals: number
}) {
  const { t } = useTranslation('mapEditor')
  const next = instructions(draft)
  return (
    <>
      {t(next.key, next.values)}
      {refusal ? (
        <>
          {' '}
          {/* A new node for every refusal, so one said before is said again. */}
          <span key={refusals} className="text-wax">
            {t(refusalKey(refusal, draft.tool), { max: MAX_AREA_POINTS })}
          </span>
        </>
      ) : null}
    </>
  )
}

function Controls({
  draft,
  busy,
  keysId,
  onPlaceCentre,
  onDraw,
}: {
  draft: Draft
  busy: boolean
  keysId: string
  onPlaceCentre: () => void
  onDraw: (event: DrawEvent) => void
}) {
  const { t } = useTranslation('mapEditor')
  const empty = draft.points.length === 0
  const finishable = draft.tool === 'polygon' || canFinish(draft)
  const button = (
    variant: 'primary' | 'secondary' | 'ghost',
    label: string,
    Icon: typeof X,
    blocked: boolean,
    act: () => void,
  ) => (
    <Button
      variant={variant}
      size="sm"
      className="aria-disabled:opacity-50"
      aria-disabled={blocked || undefined}
      onClick={() => {
        if (!blocked) act()
      }}
    >
      <Icon aria-hidden />
      {label}
    </Button>
  )
  return (
    <>
      <p id={keysId} className="text-sm text-muted">
        {t('drawing.keyboard')}
      </p>
      <div className="flex flex-wrap gap-2">
        {button('secondary', t('drawing.placeCentre'), Crosshair, busy, onPlaceCentre)}
        {button('ghost', t('drawing.undo'), Undo2, busy || empty, () => onDraw({ type: 'undo' }))}
        {finishable
          ? button('primary', t('drawing.finish'), Check, busy || !canFinish(draft), () =>
              onDraw({ type: 'finish' }),
            )
          : null}
        {/* Not while the shape is being created: that can't be taken back. */}
        {button('ghost', t('drawing.cancel'), X, busy || empty, () => onDraw({ type: 'cancel' }))}
      </div>
    </>
  )
}
