import { ArrowLeft } from 'lucide-react'
import { useCallback, useEffect, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  type AreaShape,
  type AreaView,
  deleteArea,
  type MapView,
  type PinColor,
  updateArea,
  type UpdateAreaRequest,
} from '@/api/maps'
import type { User } from '@/api/users'
import type { ViewerScope } from '@/api/viewer'
import { Button } from '@/components/ui/button'

import { AREA_PAGE_KIND, areaEffective, withAreaShape } from './editorModel'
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
import { PinColorField } from './PinLookFields'
import { ShapeField } from './ShapeField'
import { type MapWrite, type MapWrites, useSerialWrite } from './writes'

export interface AreaPanelProps {
  map: MapView
  area: AreaView
  scope: ViewerScope
  players: User[]
  names: Map<string, string>
  write: MapWrite
  /** Shows a shape typed here at once, as a drag on the map does, until its write is answered. */
  hold: MapWrites['hold']
  /**
   * Where focus goes once the panel is open: the label, selected for typing (an area just drawn),
   * or the panel's heading (opened from the list or from the canvas with the keyboard).
   */
  focus: 'label' | 'heading' | null
  onFocused: () => void
  /** Back to the list. */
  onClose: () => void
  onDeleted: (area: AreaView) => void
  /** The area moved to another floor (or the base image): the canvas follows it. */
  onFloorChanged: (floorId: string | null) => void
}

/**
 * Every field of one area (ADR-135): label, colour, description, link, floor, group, shape and
 * audience, each saved as it changes. Mounted per area, so drafts never carry over to another one.
 * The fields a pin has too are shared with its panel (`partFields.tsx`, `PartLinkField`); the shape
 * is the keyboard's way to edit what the handles on the map do.
 */
export function AreaPanel({
  map,
  area,
  scope,
  players,
  names,
  write,
  hold,
  focus,
  onFocused,
  onClose,
  onDeleted,
  onFloorChanged,
}: AreaPanelProps) {
  const { t } = useTranslation('mapEditor')
  const { t: common } = useTranslation()
  const headingId = useId()
  const heading = useRef<HTMLHeadingElement>(null)
  useEffect(() => {
    if (focus !== 'heading') return
    heading.current?.focus()
    onFocused()
  }, [focus, onFocused])
  // The area's writes go one at a time, in the order they were made (each reply is the whole map).
  const queued = useSerialWrite(write)
  const save = useCallback(
    (body: UpdateAreaRequest) =>
      queued(
        () => updateArea(area.id, body),
        (reply) => reply,
      ),
    [area.id, queued],
  )
  // A typed shape shows at once, on the map and in these fields, so the next number typed while
  // it is under way builds on it (each write sends the whole shape), and so does a drag.
  const saveShape = useCallback(
    async (body: { shape: AreaShape }) => {
      const release = hold((current) => withAreaShape(current, area.id, body.shape))
      try {
        return await save(body)
      } finally {
        release()
      }
    },
    [area.id, hold, save],
  )
  // The label as the DM last set it, its save perhaps still under way: a page made from the area
  // takes this title, not the one the cache still has.
  const [label, setLabel] = useState(area.label)
  // Arrow keys run through the colours: shown at once, saved once they rest.
  const debounced = useDebounced(CHOICE_MS)
  const color = usePendingValue<PinColor | null>(area.color ?? null)
  const group = map.groups?.find((candidate) => candidate.id === area.groupId)

  return (
    <section aria-labelledby={headingId} className="flex flex-col gap-5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 ref={heading} id={headingId} tabIndex={-1} className="font-serif text-lg font-semibold">
          {t('area.heading')}
        </h2>
        <Button variant="ghost" size="sm" onClick={onClose}>
          <ArrowLeft aria-hidden />
          {t('pin.back')}
        </Button>
      </div>

      <SealSection
        dm={area.dm}
        players={players}
        names={names}
        legend={t('area.audience')}
        visibleToAll={t('area.visibleToAll')}
        save={save}
      />

      <LabelField
        value={area.label}
        focus={focus === 'label'}
        onFocused={onFocused}
        onCommit={setLabel}
        save={save}
        invalidMessage={common('errors.invalid_pin_label')}
      />

      <ShowLabelField value={area.showLabel} save={save} />

      <PinColorField
        color={color.value}
        group={group}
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
        value={area.description}
        dm={area.dm}
        players={players}
        names={names}
        hint={t('area.descriptionHint')}
        save={save}
      />

      <PartLinkField
        map={map}
        part={area}
        noun="area"
        label={label}
        scope={scope}
        write={queued}
        saveLink={(link) => updateArea(area.id, { link })}
        defaultKind={AREA_PAGE_KIND}
        doneMessage={(title) => t('status.areaPageCreated', { title })}
      />

      <FloorField map={map} value={area.floorId} save={save} onFloorChanged={onFloorChanged} />

      <GroupField map={map} value={area.groupId} save={save} />

      <ShapeField map={map} shape={area.shape} save={saveShape} />

      <AudienceField
        dm={area.dm}
        players={players}
        legend={t('area.audience')}
        effective={(audience) => areaEffective(map, area, audience)}
        save={save}
      />

      <DeletePart
        label={t('area.delete')}
        title={t('pin.deleteTitle', { label: area.label })}
        body={t('area.deleteBody')}
        remove={() =>
          queued(
            () => deleteArea(area.id),
            (reply) => reply,
            t('status.areaDeleted', { label: area.label }),
          )
        }
        onDeleted={() => onDeleted(area)}
      />
    </section>
  )
}
