import { useQueryClient } from '@tanstack/react-query'
import type { JSONContent } from '@tiptap/core'
import { ArrowLeft, Trash2 } from 'lucide-react'
import { type KeyboardEvent, useCallback, useEffect, useId, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type Audience, contentChanged } from '@/api/content'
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
import { AudienceControl, SealLabel } from '@/components/audience'
import { RevealActions } from '@/components/RevealActions'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { RichTextEditor } from '@/editor/RichTextEditor'
import { DM_ONLY, sameAudience } from '@/lib/audience'

import { createPage } from './createPage'
import { floorsOf, isBlankDoc, isSealed, parseCoordinate, pinEffective } from './editorModel'
import { useDebounced, usePendingValue } from './panels/hooks'
import { CHOICE_MS } from './panels/logic'
import { PinLinkField } from './PinLinkField'
import { PinLookFields } from './PinLookFields'
import { useUnsaved } from './unsaved'
import type { MapWrite } from './writes'

/** How long typing in the description must pause before it is saved. */
const DESCRIPTION_SAVE_MS = 1000

const selectClass = 'h-10 rounded-sm border border-control-border bg-surface px-2 text-sm'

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
  const { t: maps } = useTranslation('maps')
  const headingId = useId()
  const heading = useRef<HTMLHeadingElement>(null)
  useEffect(() => {
    if (focus !== 'heading') return
    heading.current?.focus()
    onFocused()
  }, [focus, onFocused])
  // The pin's writes go one at a time, in the order they were made: each reply is the whole map,
  // so an older one landing last would undo a newer change.
  const queue = useRef<Promise<unknown>>(Promise.resolve())
  const waiting = useRef(0)
  const queued = useCallback<MapWrite>(
    (run, mapOf, done) => {
      waiting.current += 1
      const next = queue.current.then(() => write(run, mapOf, done))
      queue.current = next.finally(() => {
        waiting.current -= 1
      })
      return next
    },
    [write],
  )
  useUnsaved({ unsaved: () => waiting.current > 0, settled: () => queue.current })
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

  const floors = floorsOf(map)
  const group = map.groups?.find((candidate) => candidate.id === pin.groupId)
  const [revealing, setRevealing] = useState(false)
  const [confirmDelete, setConfirmDelete] = useState(false)
  const [deleteError, setDeleteError] = useState<string>()
  const [deleting, setDeleting] = useState(false)
  const deleteButton = useRef<HTMLButtonElement>(null)

  const reveal = async (audience: Audience) => {
    setRevealing(true)
    await save({ audience })
    setRevealing(false)
  }

  const remove = async () => {
    setDeleting(true)
    setDeleteError(undefined)
    const result = await queued(
      () => deletePin(pin.id),
      (reply) => reply,
      t('status.pinDeleted', { label: pin.label }),
    )
    setDeleting(false)
    if (result.ok) {
      setConfirmDelete(false)
      onDeleted(pin)
    } else setDeleteError(result.error.message)
  }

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

      {isSealed(pin) && pin.dm ? (
        <div className="seal flex flex-col gap-2">
          <SealLabel audience={pin.dm.audience} effective={pin.dm.effectiveAudience} names={names} />
          <RevealActions
            audience={pin.dm.audience}
            effective={pin.dm.effectiveAudience}
            players={players}
            pending={revealing}
            legend={t('pin.audience')}
            onReveal={(audience) => void reveal(audience)}
          />
        </div>
      ) : (
        <p className="text-sm text-muted">{t('pin.visibleToAll')}</p>
      )}

      <LabelField
        pin={pin}
        focus={focus === 'label'}
        onFocused={onFocused}
        onCommit={setLabel}
        save={save}
        invalidMessage={common('errors.invalid_pin_label')}
      />

      <label className="inline-flex min-h-6 items-center gap-2 text-sm">
        <input
          type="checkbox"
          className="size-4 accent-[var(--verdigris)]"
          checked={pin.showLabel}
          onChange={(event) => void save({ showLabel: event.target.checked })}
        />
        {t('pin.showLabel')}
      </label>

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

      <DescriptionField map={map} pin={pin} players={players} names={names} save={save} />

      <PinLinkField map={map} pin={pin} label={label} scope={scope} write={queued} />

      {floors.length > 0 ? (
        <Field label={t('pin.floor')}>
          <select
            className={selectClass}
            value={pin.floorId ?? ''}
            onChange={(event) => {
              const floorId = event.target.value || null
              void save({ floorId }).then((result) => {
                if (result.ok) onFloorChanged(floorId)
              })
            }}
          >
            <option value="">{map.baseLabel ?? maps('baseLabel')}</option>
            {floors.map((floor) => (
              <option key={floor.id} value={floor.id}>
                {floor.name}
              </option>
            ))}
          </select>
        </Field>
      ) : null}

      <Field label={t('pin.group')}>
        <select
          className={selectClass}
          value={pin.groupId ?? ''}
          onChange={(event) => void save({ groupId: event.target.value || null })}
        >
          <option value="">{t('pin.noGroup')}</option>
          {(map.groups ?? []).map((candidate) => (
            <option key={candidate.id} value={candidate.id}>
              {candidate.name}
            </option>
          ))}
        </select>
      </Field>

      <PositionField map={map} pin={pin} save={save} />

      <AudienceField map={map} pin={pin} players={players} save={save} />

      <div className="border-t border-line pt-4">
        <Button ref={deleteButton} variant="secondary" size="sm" onClick={() => setConfirmDelete(true)}>
          <Trash2 aria-hidden />
          {t('pin.delete')}
        </Button>
      </div>
      <ConfirmDialog
        open={confirmDelete}
        onOpenChange={(open) => {
          setConfirmDelete(open)
          if (!open) setDeleteError(undefined)
        }}
        title={t('pin.deleteTitle', { label: pin.label })}
        description={t('pin.deleteBody')}
        confirmLabel={t('pin.delete')}
        onConfirm={() => void remove()}
        pending={deleting}
        error={deleteError}
        returnFocusTo={deleteButton}
      />
    </section>
  )
}

type Save = (body: UpdatePinRequest) => ReturnType<MapWrite>

/** The label: saved when it loses focus or on Enter; never empty. */
function LabelField({
  pin,
  focus,
  onFocused,
  onCommit,
  save,
  invalidMessage,
}: {
  pin: PinView
  focus: boolean
  onFocused: () => void
  /** A label is being saved. */
  onCommit: (label: string) => void
  save: Save
  invalidMessage: string
}) {
  const { t } = useTranslation('mapEditor')
  const [label, setLabel] = useState(pin.label)
  const [error, setError] = useState<string>()
  const input = useRef<HTMLInputElement>(null)
  // What was last sent, so Enter followed by leaving the field saves once.
  const sent = useRef(pin.label)

  useEffect(() => {
    if (!focus) return
    input.current?.focus()
    input.current?.select()
    onFocused()
  }, [focus, onFocused])

  const commit = async () => {
    const value = label.trim()
    if (value === '') {
      setError(invalidMessage)
      return
    }
    if (value === sent.current) return
    sent.current = value
    setError(undefined)
    onCommit(value)
    const result = await save({ label: value })
    if (!result.ok) {
      sent.current = pin.label
      setError(result.error.message)
    }
  }
  // Typed but not sent (or refused, or left blank): leaving the editor sends it, or asks.
  useUnsaved({ unsaved: () => label.trim() !== sent.current, flush: () => void commit() })

  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Enter') {
      event.preventDefault()
      void commit()
    }
  }

  return (
    <Field label={t('pin.label')} error={error}>
      <Input
        ref={input}
        value={label}
        maxLength={100}
        onChange={(event) => {
          setLabel(event.target.value)
          setError(undefined)
        }}
        onBlur={() => void commit()}
        onKeyDown={onKeyDown}
      />
    </Field>
  )
}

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

/**
 * The description (restricted rich text, ADR-110), saved after a pause in typing, when focus
 * leaves it, and when the panel closes.
 */
function DescriptionField({
  map,
  pin,
  players,
  names,
  save,
}: {
  map: MapView
  pin: PinView
  players: User[]
  names: Map<string, string>
  save: Save
}) {
  const { t } = useTranslation('mapEditor')
  const queryClient = useQueryClient()
  const headingId = useId()
  const timer = useRef<number | undefined>(undefined)
  const pending = useRef<JSONContent | null>(null)
  // One save at a time, in order, so an older text never lands after a newer one.
  const queue = useRef<Promise<unknown>>(Promise.resolve())

  const flush = useCallback(() => {
    window.clearTimeout(timer.current)
    const doc = pending.current
    if (!doc) return
    pending.current = null
    queue.current = queue.current
      .then(() => save({ description: isBlankDoc(doc) ? null : doc }))
      .then((result) => {
        // Refused: it waits again (unless newer text does), so the next save tries it once more.
        if (!result.ok) pending.current ??= doc
      })
  }, [save])
  useEffect(() => () => flush(), [flush])
  useUnsaved({ unsaved: () => pending.current !== null, flush, settled: () => queue.current })

  const env = useMemo(
    () => ({
      players,
      names,
      pageEffective: pin.dm?.effectiveAudience,
      mentionStatus: new Map((pin.dm?.mentions ?? []).map((mention) => [mention.pageId, mention.status])),
    }),
    [players, names, pin.dm],
  )
  const universeId = map.universe.id
  const quickCreate = useCallback(
    async (title: string) => {
      const page = await createPage({ universeId, title })
      contentChanged(queryClient)
      return { id: page.id, title: page.title }
    },
    [universeId, queryClient],
  )

  return (
    <div
      className="flex flex-col gap-2"
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) flush()
      }}
    >
      <h3 id={headingId} className="text-sm font-medium">
        {t('pin.description')}
      </h3>
      <p className="text-sm text-muted">{t('pin.descriptionHint')}</p>
      <RichTextEditor
        content={pin.description ?? null}
        profile="pin"
        labelledBy={headingId}
        env={env}
        onQuickCreate={quickCreate}
        toolbarClassName="top-14 xl:top-0"
        onChange={(doc) => {
          pending.current = doc
          window.clearTimeout(timer.current)
          timer.current = window.setTimeout(flush, DESCRIPTION_SAVE_MS)
        }}
      />
    </div>
  )
}

/**
 * Who can see the pin, with what its group, floor and map leave of that. "Specific players" with
 * nobody ticked yet is kept here until a player is ticked (saved, it would be DM-only).
 */
function AudienceField({
  map,
  pin,
  players,
  save,
}: {
  map: MapView
  pin: PinView
  players: User[]
  save: Save
}) {
  const { t } = useTranslation('mapEditor')
  const saved = pin.dm?.audience ?? DM_ONLY
  // A choice not yet reflected by the server, and the saved audience it was made from: once the
  // server's audience changes (this save, or a reveal), the server's wins.
  const [draft, setDraft] = useState<{ audience: Audience; from: Audience }>()
  const value = draft && sameAudience(draft.from, saved) ? draft.audience : saved

  const change = async (audience: Audience) => {
    setDraft({ audience, from: saved })
    if (audience.kind === 'players' && audience.players.length === 0) return
    if (sameAudience(audience, saved)) return
    const result = await save({ audience })
    if (!result.ok) setDraft(undefined)
  }

  return (
    <AudienceControl
      legend={t('pin.audience')}
      value={value}
      players={players}
      effective={pinEffective(map, pin, value)}
      onChange={(audience) => void change(audience)}
    />
  )
}
