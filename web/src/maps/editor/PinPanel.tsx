import { ArrowLeft } from 'lucide-react'
import { useCallback, useEffect, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  deletePin,
  type MapView,
  type PinColor,
  type PinIcon,
  type PinView,
  updatePin,
  type UpdatePinRequest,
} from '@/api/maps'
import type { User } from '@/api/users'
import type { ViewerScope } from '@/api/viewer'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'

import { parseCoordinate, PIN_PAGE_KIND, pinEffective } from './editorModel'
import { useDebounced, usePendingValue } from './panels/hooks'
import { CHOICE_MS } from './panels/logic'
import { PartLinkField } from './PartLinkField'
import {
  AudienceField,
  DeletePart,
  DescriptionField,
  FloorField,
  GroupField,
  LabelField,
  SealSection,
  ShowLabelField,
} from './partFields'
import { PinLookFields } from './PinLookFields'
import { type MapWrite, useSerialWrite } from './writes'

export interface PinPanelProps {
  map: MapView
  pin: PinView
  scope: ViewerScope
  players: User[]
  names: Map<string, string>
  write: MapWrite
  /**
   * Where focus goes once the panel is open: the label, selected for typing (a pin just added), or
   * the panel's heading (opened from the pin list, which it replaces).
   */
  focus: 'label' | 'heading' | null
  onFocused: () => void
  /** Back to the list of pins. */
  onClose: () => void
  onDeleted: (pin: PinView) => void
  /** The pin moved to another floor (or the base image): the canvas follows it. */
  onFloorChanged: (floorId: string | null) => void
}

/**
 * Every field of one pin (SPEC §8): label, icon, colour, description, link, floor, group and
 * audience, each saved as it changes. Mounted per pin, so drafts never carry over to another one.
 * The fields an area has too are shared with its panel (`partFields.tsx`, `PartLinkField`).
 */
export function PinPanel({
  map,
  pin,
  scope,
  players,
  names,
  write,
  focus,
  onFocused,
  onClose,
  onDeleted,
  onFloorChanged,
}: PinPanelProps) {
  const { t } = useTranslation('mapEditor')
  const { t: common } = useTranslation()
  const headingId = useId()
  const heading = useRef<HTMLHeadingElement>(null)
  useEffect(() => {
    if (focus !== 'heading') return
    heading.current?.focus()
    onFocused()
  }, [focus, onFocused])
  // The pin's writes go one at a time, in the order they were made (each reply is the whole map).
  const queued = useSerialWrite(write)
  const save = useCallback(
    (body: UpdatePinRequest) =>
      queued(
        () => updatePin(pin.id, body),
        (reply) => reply,
      ),
    [pin.id, queued],
  )
  // The label as the DM last set it, its save perhaps still under way: a page made from the pin
  // takes this title (SPEC §8), not the one the cache still has.
  const [label, setLabel] = useState(pin.label)
  // Arrow keys run through icons and colours: shown at once, saved once they rest.
  const debounced = useDebounced(CHOICE_MS)
  const icon = usePendingValue<PinIcon | null>(pin.icon ?? null)
  const color = usePendingValue<PinColor | null>(pin.color ?? null)
  const group = map.groups?.find((candidate) => candidate.id === pin.groupId)

  return (
    <section aria-labelledby={headingId} className="flex flex-col gap-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 ref={heading} id={headingId} tabIndex={-1} className="font-serif text-lg font-semibold">
          {t('pin.heading')}
        </h2>
        <Button variant="ghost" size="sm" onClick={onClose}>
          <ArrowLeft aria-hidden />
          {t('pin.back')}
        </Button>
      </div>

      <SealSection
        dm={pin.dm}
        players={players}
        names={names}
        legend={t('pin.audience')}
        visibleToAll={t('pin.visibleToAll')}
        save={save}
      />

      <LabelField
        value={pin.label}
        focus={focus === 'label'}
        onFocused={onFocused}
        onCommit={setLabel}
        save={save}
        invalidMessage={common('errors.invalid_pin_label')}
      />

      <ShowLabelField value={pin.showLabel} save={save} />

      <PinLookFields
        icon={icon.value}
        color={color.value}
        group={group}
        onIcon={(next) => {
          icon.choose(next)
          debounced('icon', () => {
            void save({ icon: next }).then((result) => {
              if (!result.ok) icon.clear()
            })
          })
        }}
        onColor={(next) => {
          color.choose(next)
          debounced('color', () => {
            void save({ color: next }).then((result) => {
              if (!result.ok) color.clear()
            })
          })
        }}
      />

      <DescriptionField
        map={map}
        value={pin.description}
        dm={pin.dm}
        players={players}
        names={names}
        hint={t('pin.descriptionHint')}
        save={save}
      />

      <PartLinkField
        map={map}
        part={pin}
        noun="pin"
        label={label}
        scope={scope}
        write={queued}
        saveLink={(link) => updatePin(pin.id, { link })}
        defaultKind={PIN_PAGE_KIND}
        doneMessage={(title) => t('status.pageCreated', { title })}
      />

      <FloorField map={map} value={pin.floorId} save={save} onFloorChanged={onFloorChanged} />

      <GroupField map={map} value={pin.groupId} save={save} />

      <PositionField map={map} pin={pin} save={save} />

      <AudienceField
        dm={pin.dm}
        players={players}
        legend={t('pin.audience')}
        effective={(audience) => pinEffective(map, pin, audience)}
        save={save}
      />

      <DeletePart
        label={t('pin.delete')}
        title={t('pin.deleteTitle', { label: pin.label })}
        body={t('pin.deleteBody')}
        remove={() =>
          queued(
            () => deletePin(pin.id),
            (reply) => reply,
            t('status.pinDeleted', { label: pin.label }),
          )
        }
        onDeleted={() => onDeleted(pin)}
      />
    </section>
  )
}

type Save = (body: UpdatePinRequest) => ReturnType<MapWrite>

/** The position in base-image pixels: the keyboard's way to move a pin (dragging needs a pointer). */
function PositionField({ map, pin, save }: { map: MapView; pin: PinView; save: Save }) {
  const { t } = useTranslation('mapEditor')
  const ids = { hint: useId(), x: useId(), y: useId() }
  const width = map.image?.width ?? 0
  const height = map.image?.height ?? 0
  const round = (value: number) => String(Math.round(value))
  // Each coordinate's text while it is typed; `undefined` shows the pin's own.
  const [drafts, setDrafts] = useState<{ x?: string; y?: string }>({})
  const [error, setError] = useState<string>()

  const commit = async (axis: 'x' | 'y') => {
    const text = drafts[axis]
    if (text === undefined) return
    const max = axis === 'x' ? width : height
    const value = parseCoordinate(text, max)
    if (value === undefined) {
      setError(t('pin.positionInvalid', { max }))
      return
    }
    setError(undefined)
    if (value !== pin[axis]) await save(axis === 'x' ? { x: value } : { y: value })
    setDrafts((current) => ({ ...current, [axis]: undefined }))
  }

  const field = (axis: 'x' | 'y', label: string) => (
    <div className="flex flex-col gap-1">
      <label htmlFor={ids[axis]} className="text-sm">
        {label}
      </label>
      <Input
        id={ids[axis]}
        inputMode="decimal"
        className="w-28"
        value={drafts[axis] ?? round(pin[axis])}
        aria-describedby={ids.hint}
        aria-invalid={error ? true : undefined}
        onChange={(event) => setDrafts((current) => ({ ...current, [axis]: event.target.value }))}
        onBlur={() => void commit(axis)}
        onKeyDown={(event) => {
          if (event.key === 'Enter') {
            event.preventDefault()
            void commit(axis)
          }
        }}
      />
    </div>
  )

  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="mb-1 text-sm font-medium">{t('pin.position')}</legend>
      <div className="flex flex-wrap gap-3">
        {field('x', t('pin.x'))}
        {field('y', t('pin.y'))}
      </div>
      <p id={ids.hint} className={error ? 'text-sm text-wax' : 'text-sm text-muted'}>
        {error ?? t('pin.positionHint')}
      </p>
    </fieldset>
  )
}
