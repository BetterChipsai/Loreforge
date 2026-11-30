import { Trash2 } from 'lucide-react'
import { type FormEvent, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  createPinGroup,
  deletePinGroup,
  type MapView,
  orderPinGroups,
  type PinColor,
  type PinGroupView,
  type PinIcon,
  updatePinGroup,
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
import { type MapWrites, useDebounced, useLatestMap, useMapWrites, usePendingValue } from './hooks'
import { areasInGroup, CHOICE_MS, moved, pinsInGroup } from './logic'
import {
  ColorChoice,
  GroupBadge,
  IconChoice,
  InlineError,
  NameField,
  PanelHeading,
  PartAudience,
} from './parts'

/**
 * Groups (SPEC §8, ADR-134): the legend's toggles, in order, for pins and areas alike. Each has a
 * name, a colour (and an icon for pins) its pins and areas wear unless they have their own, an
 * audience that narrows them, and whether it is on when the map opens. New groups are DM-only
 * (INV-6).
 */
export function GroupsPanel({ map, onChanged }: MapPanelProps) {
  const { t } = useTranslation('mapSettings')
  const scope = useViewerScope()
  const { players, names } = usePlayers(scope.isDm)
  const toMessage = useErrorMessage()
  const { latest, changed } = useLatestMap(map, onChanged)
  const writes = useMapWrites(changed)
  const debounced = useDebounced(CHOICE_MS)
  const headingId = useId()
  const [deleting, setDeleting] = useState<PinGroupView | null>(null)
  const [deleteError, setDeleteError] = useState<unknown>(null)
  const [deletePending, setDeletePending] = useState(false)
  const groups = map.groups ?? []
  // Cancelling returns focus to the delete button; after a delete (the button is gone with its
  // group) it goes to the panel instead.
  const sectionRef = useRef<HTMLElement>(null)
  const afterDelete = useRef<HTMLElement | null>(null)

  // The order is worked out when the write's turn comes, from the order the moves before it left.
  const move = (group: PinGroupView, step: -1 | 1) => {
    void writes.run(async () => {
      const ids = (latest.current.groups ?? []).map((other) => other.id)
      const order = moved(ids, group.id, step)
      return order ? orderPinGroups(map.id, order) : null
    }, group.id)
  }

  const confirmDelete = async () => {
    if (!deleting) return
    setDeletePending(true)
    setDeleteError(null)
    try {
      const view = await deletePinGroup(deleting.id)
      changed(view)
      afterDelete.current = sectionRef.current
      setDeleting(null)
    } catch (error) {
      setDeleteError(error)
    } finally {
      setDeletePending(false)
    }
  }

  return (
    <section
      ref={sectionRef}
      tabIndex={-1}
      aria-labelledby={headingId}
      className="flex flex-col gap-4 focus:outline-none"
    >
      <PanelHeading id={headingId}>{t('groups.title')}</PanelHeading>
      <p className="text-sm text-muted">{t('groups.intro')}</p>
      {groups.length === 0 ? (
        <p className="text-sm text-muted">{t('groups.empty')}</p>
      ) : (
        <ul className="flex flex-col gap-3">
          {groups.map((group, index) => (
            <GroupRow
              key={group.id}
              map={map}
              group={group}
              index={index}
              total={groups.length}
              players={players}
              names={names}
              writes={writes}
              debounced={debounced}
              onMove={(step) => move(group, step)}
              onDelete={() => {
                setDeleteError(null)
                afterDelete.current = null
                setDeleting(group)
              }}
            />
          ))}
        </ul>
      )}
      <AddGroup mapId={map.id} writes={writes} />
      <ConfirmDialog
        open={deleting !== null}
        onOpenChange={(open) => {
          if (!open) setDeleting(null)
        }}
        title={t('groups.deleteTitle', { name: deleting?.name ?? '' })}
        description={t('groups.deleteBody')}
        confirmLabel={t('delete', { name: deleting?.name ?? '' })}
        pending={deletePending}
        error={deleteError ? toMessage(deleteError).message : undefined}
        returnFocusTo={afterDelete}
        onConfirm={() => void confirmDelete()}
      />
    </section>
  )
}

function GroupRow({
  map,
  group,
  index,
  total,
  players,
  names,
  writes,
  debounced,
  onMove,
  onDelete,
}: {
  map: MapView
  group: PinGroupView
  /** Where the group is in the legend, and how many groups there are. */
  index: number
  total: number
  players: User[]
  names: Map<string, string>
  writes: MapWrites
  debounced: (key: string, fn: () => void) => void
  onMove: (step: -1 | 1) => void
  onDelete: () => void
}) {
  const { t } = useTranslation('mapSettings')
  const toMessage = useErrorMessage()
  const color = usePendingValue<PinColor>(group.color)
  const icon = usePendingValue<PinIcon>(group.icon)
  const defaultOn = usePendingValue(group.defaultOn)
  const failure = writes.failure?.where === group.id ? toMessage(writes.failure.error) : undefined
  const count = pinsInGroup(map, group.id)
  const areaCount = areasInGroup(map, group.id)

  /** Saves a change; if it fails, the control shows the saved value again. */
  const save = (change: Parameters<typeof updatePinGroup>[1], undo: () => void) =>
    void writes
      .run(() => updatePinGroup(group.id, change), group.id)
      .then((view) => {
        if (!view) undo()
      })

  return (
    <li className="flex flex-col gap-3 rounded-sm border border-line p-3">
      <div className="flex items-end gap-2">
        <GroupBadge color={color.value} icon={icon.value} />
        <div className="min-w-0 flex-1">
          <NameField
            label={t('name')}
            accessibleName={t('nameOf', { name: group.name })}
            value={group.name}
            error={failure?.field === 'name' ? failure.message : undefined}
            onSave={(name) => save({ name }, () => undefined)}
          />
        </div>
        <MoveButtons name={group.name} index={index} count={total} onMove={onMove} />
        <Button
          variant="ghost"
          size="icon"
          className="size-8"
          aria-label={t('delete', { name: group.name })}
          title={t('delete', { name: group.name })}
          onClick={onDelete}
        >
          <Trash2 aria-hidden />
        </Button>
      </div>
      <p className="text-xs text-muted">
        {areaCount > 0 && count > 0
          ? t('groups.pinsAndAreas', {
              pins: t('groups.pins', { count }),
              areas: t('groups.areas', { count: areaCount }),
            })
          : areaCount > 0
            ? t('groups.areas', { count: areaCount })
            : t('groups.pins', { count })}
      </p>
      <ColorChoice
        legend={t('groups.color')}
        srLegend={t('groups.colorOf', { name: group.name })}
        value={color.value}
        onChange={(next) => {
          color.choose(next)
          debounced(`${group.id}:color`, () => save({ color: next }, color.clear))
        }}
      />
      <IconChoice
        label={t('groups.icon')}
        srLabel={t('groups.iconOf', { name: group.name })}
        value={icon.value}
        onChange={(next) => {
          icon.choose(next)
          debounced(`${group.id}:icon`, () => save({ icon: next }, icon.clear))
        }}
      />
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
        {t('groups.defaultOn')}
      </label>
      {group.dm ? (
        <PartAudience
          audience={group.dm.audience}
          effective={group.dm.effectiveAudience}
          names={names}
          players={players}
          legend={t('audienceOf', { name: group.name })}
          pending={writes.saving}
          onReveal={(audience) => save({ audience }, () => undefined)}
        />
      ) : null}
      {failure && failure.field !== 'name' ? <InlineError>{failure.message}</InlineError> : null}
    </li>
  )
}

/** Adds a group: DM-only until revealed (INV-6). */
function AddGroup({ mapId, writes }: { mapId: string; writes: MapWrites }) {
  const { t } = useTranslation('mapSettings')
  const toMessage = useErrorMessage()
  const headingId = useId()
  const [name, setName] = useState('')
  const [color, setColor] = useState<PinColor>('ink')
  const [icon, setIcon] = useState<PinIcon>('mapPin')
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
      .run(
        async () => (await createPinGroup(mapId, { name: sent, color, icon, audience: DM_ONLY })).map,
        'add',
      )
      .then((view) => {
        if (!view) return
        setName('')
        setAdded(t('groups.added', { name: sent }))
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
        {t('groups.add')}
      </h3>
      {failure && failure.field !== 'name' ? <Alert tone="error">{failure.message}</Alert> : null}
      <Field
        label={t('name')}
        error={blank ? t('groups.nameRequired') : failure?.field === 'name' ? failure.message : undefined}
      >
        <Input
          className="h-9"
          value={name}
          maxLength={100}
          placeholder={t('groups.namePlaceholder')}
          onChange={(event) => {
            setName(event.target.value)
            setAdded('')
          }}
        />
      </Field>
      <ColorChoice legend={t('groups.color')} value={color} onChange={setColor} />
      <IconChoice label={t('groups.icon')} value={icon} onChange={setIcon} />
      <p className="text-xs text-muted">{t('groups.addNote')}</p>
      <div className="flex flex-wrap items-center gap-3">
        <Button type="submit" variant="secondary" size="sm" disabled={writes.saving}>
          {t('groups.addButton')}
        </Button>
        <p role="status" className="text-sm text-muted">
          {added}
        </p>
      </div>
    </form>
  )
}
