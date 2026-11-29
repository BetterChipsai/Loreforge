import { useQueryClient } from '@tanstack/react-query'
import type { JSONContent } from '@tiptap/core'
import { Trash2 } from 'lucide-react'
import { type KeyboardEvent, useCallback, useEffect, useId, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type Audience, contentChanged } from '@/api/content'
import type { AreaView, MapView, PinView, UpdatePinRequest } from '@/api/maps'
import type { User } from '@/api/users'
import { AudienceControl, SealLabel } from '@/components/audience'
import { RevealActions } from '@/components/RevealActions'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { RichTextEditor } from '@/editor/RichTextEditor'
import { DM_ONLY, sameAudience } from '@/lib/audience'

import { createPage } from './createPage'
import { floorsOf, isBlankDoc, isSealed } from './editorModel'
import { useUnsaved } from './unsaved'
import type { WriteResult } from './writes'

/**
 * The fields pins and areas share (SPEC §8, ADR-135), each saved as it changes through the panel's
 * own `save`. The copy that names the part ("Who can see this pin") comes from the panel.
 */

/** What a pin's and an area's writes both take. */
export type PartFields = Pick<
  UpdatePinRequest,
  'label' | 'showLabel' | 'color' | 'description' | 'link' | 'floorId' | 'groupId' | 'audience'
>

/** Saves some of a part's fields; answers like every map write. */
export type PartSave = (body: PartFields) => Promise<WriteResult<MapView>>

/** A pin's or an area's DM block: its audiences, its link and the status of its mentions. */
export type PartDm = NonNullable<PinView['dm'] | AreaView['dm']>

/** How long typing in the description must pause before it is saved. */
const DESCRIPTION_SAVE_MS = 1000

const selectClass = 'h-10 rounded-sm border border-control-border bg-surface px-2 text-sm'

/**
 * Who can see the part, when not every player can, with one-click reveals; otherwise `visibleToAll`
 * says that everyone can.
 */
export function SealSection({
  dm,
  players,
  names,
  legend,
  visibleToAll,
  save,
}: {
  dm: PartDm | null | undefined
  players: User[]
  names: Map<string, string>
  /** Names the reveal choices ("Who can see this pin"). */
  legend: string
  visibleToAll: string
  save: PartSave
}) {
  const [revealing, setRevealing] = useState(false)

  const reveal = async (audience: Audience) => {
    setRevealing(true)
    await save({ audience })
    setRevealing(false)
  }

  return isSealed({ dm }) && dm ? (
    <div className="seal flex flex-col gap-2">
      <SealLabel audience={dm.audience} effective={dm.effectiveAudience} names={names} />
      <RevealActions
        audience={dm.audience}
        effective={dm.effectiveAudience}
        players={players}
        pending={revealing}
        legend={legend}
        onReveal={(audience) => void reveal(audience)}
      />
    </div>
  ) : (
    <p className="text-sm text-muted">{visibleToAll}</p>
  )
}

/** The label: saved when it loses focus or on Enter; never empty. */
export function LabelField({
  value,
  focus,
  onFocused,
  onCommit,
  save,
  invalidMessage,
}: {
  /** The label as saved. */
  value: string
  /** Focus the field and select its text (a part just added). */
  focus: boolean
  onFocused: () => void
  /** A label is being saved. */
  onCommit: (label: string) => void
  save: PartSave
  /** What an empty label says. */
  invalidMessage: string
}) {
  const { t } = useTranslation('mapEditor')
  const [label, setLabel] = useState(value)
  const [error, setError] = useState<string>()
  const input = useRef<HTMLInputElement>(null)
  // What was last sent, so Enter followed by leaving the field saves once.
  const sent = useRef(value)

  useEffect(() => {
    if (!focus) return
    input.current?.focus()
    input.current?.select()
    onFocused()
  }, [focus, onFocused])

  const commit = async () => {
    const trimmed = label.trim()
    if (trimmed === '') {
      setError(invalidMessage)
      return
    }
    if (trimmed === sent.current) return
    sent.current = trimmed
    setError(undefined)
    onCommit(trimmed)
    const result = await save({ label: trimmed })
    if (!result.ok) {
      sent.current = value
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

/** Whether the label is shown on the map, or only named for screen readers. */
export function ShowLabelField({ value, save }: { value: boolean; save: PartSave }) {
  const { t } = useTranslation('mapEditor')
  return (
    <label className="inline-flex min-h-6 items-center gap-2 text-sm">
      <input
        type="checkbox"
        className="size-4 accent-[var(--verdigris)]"
        checked={value}
        onChange={(event) => void save({ showLabel: event.target.checked })}
      />
      {t('pin.showLabel')}
    </label>
  )
}

/**
 * The description (restricted rich text, ADR-110), saved after a pause in typing, when focus
 * leaves it, and when the panel closes.
 */
export function DescriptionField({
  map,
  value,
  dm,
  players,
  names,
  hint,
  save,
}: {
  map: MapView
  value: JSONContent | null | undefined
  /** Who can see the part, and its mentions' statuses: what mentions in it are checked against. */
  dm: PartDm | null | undefined
  players: User[]
  names: Map<string, string>
  /** Says where the description shows ("Shown when someone opens the pin…"). */
  hint: string
  save: PartSave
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
      pageEffective: dm?.effectiveAudience,
      mentionStatus: new Map((dm?.mentions ?? []).map((mention) => [mention.pageId, mention.status])),
    }),
    [players, names, dm],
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
      <p className="text-sm text-muted">{hint}</p>
      <RichTextEditor
        content={value ?? null}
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

/** The floor the part lies on, or the base image; only when the map has floors. */
export function FloorField({
  map,
  value,
  save,
  onFloorChanged,
}: {
  map: MapView
  value: string | null | undefined
  save: PartSave
  /** The part moved to another floor (or the base image): the canvas follows it. */
  onFloorChanged: (floorId: string | null) => void
}) {
  const { t } = useTranslation('mapEditor')
  const { t: maps } = useTranslation('maps')
  const floors = floorsOf(map)
  if (floors.length === 0) return null
  return (
    <Field label={t('pin.floor')}>
      <select
        className={selectClass}
        value={value ?? ''}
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
  )
}

/** The part's group, whose legend toggle shows and hides it, or none. */
export function GroupField({
  map,
  value,
  save,
}: {
  map: MapView
  value: string | null | undefined
  save: PartSave
}) {
  const { t } = useTranslation('mapEditor')
  return (
    <Field label={t('pin.group')}>
      <select
        className={selectClass}
        value={value ?? ''}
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
  )
}

/**
 * Who can see the part, with what its group, floor and map leave of that. "Specific players" with
 * nobody ticked yet is kept here until a player is ticked (saved, it would be DM-only).
 */
export function AudienceField({
  dm,
  players,
  legend,
  effective,
  save,
}: {
  dm: PartDm | null | undefined
  players: User[]
  /** "Who can see this pin". */
  legend: string
  /** The part's effective audience if it were given `audience` (it ∩ group ∩ floor ∩ map). */
  effective: (audience: Audience) => Audience
  save: PartSave
}) {
  const saved = dm?.audience ?? DM_ONLY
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
      legend={legend}
      value={value}
      players={players}
      effective={effective(value)}
      onChange={(audience) => void change(audience)}
    />
  )
}

/** "Delete pin" (or area), after the DM confirms. */
export function DeletePart({
  label,
  title,
  body,
  remove,
  onDeleted,
}: {
  /** The button's and the confirmation's ("Delete pin"). */
  label: string
  /** The confirmation's title ("Delete “Old tower”?"). */
  title: string
  body: string
  remove: () => Promise<WriteResult<unknown>>
  onDeleted: () => void
}) {
  const [confirming, setConfirming] = useState(false)
  const [error, setError] = useState<string>()
  const [deleting, setDeleting] = useState(false)
  const button = useRef<HTMLButtonElement>(null)

  const confirm = async () => {
    setDeleting(true)
    setError(undefined)
    const result = await remove()
    setDeleting(false)
    if (result.ok) {
      setConfirming(false)
      onDeleted()
    } else setError(result.error.message)
  }

  return (
    <>
      <div className="border-t border-line pt-4">
        <Button ref={button} variant="secondary" size="sm" onClick={() => setConfirming(true)}>
          <Trash2 aria-hidden />
          {label}
        </Button>
      </div>
      <ConfirmDialog
        open={confirming}
        onOpenChange={(open) => {
          setConfirming(open)
          if (!open) setError(undefined)
        }}
        title={title}
        description={body}
        confirmLabel={label}
        onConfirm={() => void confirm()}
        pending={deleting}
        error={error}
        returnFocusTo={button}
      />
    </>
  )
}
