import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { type FormEvent, type RefObject, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type Audience, contentChanged, type PageView, pageQuery } from '@/api/content'
import { createRelation, type RelationNotes, type RelationView, updateRelation } from '@/api/relations'
import type { User } from '@/api/users'
import { useViewerScope } from '@/api/viewer'
import { AudienceControl } from '@/components/audience'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { DM_ONLY, intersectAudience } from '@/lib/audience'
import { useErrorMessage } from '@/lib/errors'

import type { InWorldDate } from '../fields/values'
import { WorldDateInput } from '../fields/DateInput'
import { SlotAudience } from '../fields/SlotAudience'
import {
  allows,
  type Endpoints,
  type PageKind,
  PANEL_GROUPS,
  type RelationKind,
  relationKinds,
  relationMeta,
} from '../meta'
import { relationGate, sheetData } from '../sheet'
import { useKindText } from '../text'
import { type PickedPage, PagePicker } from './PagePicker'

type Direction = 'outgoing' | 'incoming'

/** Attitude labels, indexed by attitude + 3 (−3 … +3). */
const ATTITUDE_KEYS = [
  'relation.attitude.minus3',
  'relation.attitude.minus2',
  'relation.attitude.minus1',
  'relation.attitude.plus0',
  'relation.attitude.plus1',
  'relation.attitude.plus2',
  'relation.attitude.plus3',
] as const
const NOTE_KEYS = [
  'nicknames',
  'reason',
  'commonalities',
  'acquaintances',
  'legalStatus',
  'sharedSecrets',
] as const
type NoteKey = (typeof NOTE_KEYS)[number]
type NoteSlot = { value?: string; audience?: Audience }

/** What a relation-backed field offers: its kinds, from this page's end, to allowed pages. */
export interface RelationPreset {
  kinds: readonly RelationKind[]
  direction: Direction
  other: Endpoints
}

function optionKey(kind: RelationKind, direction: Direction) {
  return `${kind}:${direction}`
}

/** Kinds offered in one direction only: symmetric ones read the same both ways, custom ones carry both labels. */
function oneOption(kind: RelationKind) {
  return kind === 'custom' || relationMeta(kind).symmetric
}

/**
 * Creates or changes a relation (SPEC §5.3): the kind read from this page, the other page, a
 * descriptor, attitudes both ways, dates, the six notes with their own audiences, and the
 * relation's audience (DM-only by default, INV-6).
 */
export function RelationDialog({
  page,
  relation,
  preset,
  players,
  names,
  onClose,
  onSaved,
  returnFocusTo,
}: {
  /** The page the dialog is opened from, as the DM sees it (its audience and sheet gate relations). */
  page: Pick<PageView, 'id' | 'kind' | 'sheet' | 'dm'>
  /** The relation to change; absent to create one. */
  relation?: RelationView | undefined
  preset?: RelationPreset | undefined
  players: User[]
  names: Map<string, string>
  onClose: () => void
  /** Called once the relation is saved, before the dialog closes. */
  onSaved?: () => void
  returnFocusTo?: RefObject<HTMLElement | null>
}) {
  const { t } = useTranslation()
  const text = useKindText()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const scope = useViewerScope()
  const ids = { descriptor: useId(), since: useId(), until: useId() }
  const dm = relation?.dm

  const options = relationKinds().flatMap((meta) => {
    const out: { kind: RelationKind; direction: Direction }[] = []
    // A stored relation keeps both pages, so only kinds that fit the other page where it stands.
    const fitsOther = (direction: Direction) =>
      !relation ||
      (allows(direction === 'outgoing' ? meta.targets : meta.sources, relation.other.kind) &&
        (meta.targetRule !== 'sameKind' || relation.other.kind === page.kind))
    const fits = (direction: Direction) =>
      fitsOther(direction) &&
      (!preset || (preset.kinds.includes(meta.kind) && (meta.symmetric || preset.direction === direction)))
    if (allows(meta.sources, page.kind) && fits('outgoing'))
      out.push({ kind: meta.kind, direction: 'outgoing' })
    // A custom relation carries its own labels both ways, so one direction is enough.
    if (!oneOption(meta.kind) && allows(meta.targets, page.kind) && fits('incoming'))
      out.push({ kind: meta.kind, direction: 'incoming' })
    return out
  })
  const initial = relation ? { kind: relation.kind, direction: relation.direction } : options[0]
  const [choice, setChoice] = useState(initial)
  // A symmetric or custom relation seen from its target is stored "incoming", but is offered
  // once, as "outgoing" (it reads the same both ways, or carries its own labels): show that one.
  // The stored direction still decides how labels and attitudes are saved.
  const shown: { kind: RelationKind; direction: Direction } | undefined = choice && {
    kind: choice.kind,
    direction: oneOption(choice.kind) ? 'outgoing' : choice.direction,
  }
  if (shown && !options.some((option) => option.kind === shown.kind && option.direction === shown.direction))
    options.push(shown)
  /** A stored relation the DM gave another kind, or turned around. */
  const reshaped =
    relation !== undefined &&
    choice !== undefined &&
    (choice.kind !== relation.kind || choice.direction !== relation.direction)
  const [other, setOther] = useState<PickedPage | undefined>(
    relation ? { id: relation.other.id, title: relation.other.title, kind: relation.other.kind } : undefined,
  )
  // The other page as the DM sees it, for a new or reshaped relation: its audience and sheet
  // narrow it too.
  const otherPage = useQuery({
    ...pageQuery(scope, other?.id ?? ''),
    enabled: other !== undefined && (!relation || reshaped),
  })
  const outgoing = choice?.direction === 'outgoing'
  const [descriptor, setDescriptor] = useState(relation?.descriptor ?? '')
  const [myLabel, setMyLabel] = useState(
    (outgoing ? dm?.customLabel : dm?.customInverse) ?? relation?.label ?? '',
  )
  const [theirLabel, setTheirLabel] = useState((outgoing ? dm?.customInverse : dm?.customLabel) ?? '')
  const [toward, setToward] = useState<number | undefined>(relation?.attitude?.towardOther ?? undefined)
  const [from, setFrom] = useState<number | undefined>(relation?.attitude?.fromOther ?? undefined)
  const [since, setSince] = useState<InWorldDate | undefined>(
    (relation?.since as InWorldDate | undefined) ?? undefined,
  )
  const [until, setUntil] = useState<InWorldDate | undefined>(
    (relation?.until as InWorldDate | undefined) ?? undefined,
  )
  const [notes, setNotes] = useState<Record<NoteKey, NoteSlot>>(() => {
    const stored = (relation?.notes ?? {}) as Record<string, NoteSlot | undefined>
    return Object.fromEntries(NOTE_KEYS.map((key) => [key, { ...(stored[key] ?? {}) }])) as Record<
      NoteKey,
      NoteSlot
    >
  })
  const [audience, setAudience] = useState<Audience>(dm?.audience ?? DM_ONLY)

  // What narrows the relation besides its own audience (INV-3): both pages and the gates their
  // sheets put on this kind (ADR-023). A stored relation has it from the server; a new or
  // reshaped one is worked out from both pages (the server's value is authoritative).
  const container = ((): Audience | undefined => {
    if (dm && !reshaped) return dm.containerAudience
    if (!choice || !page.dm) return undefined
    const here: 'source' | 'target' = choice.direction === 'outgoing' ? 'source' : 'target'
    let narrowed = page.dm.effectiveAudience
    const gate = relationGate(page.kind, sheetData(page.sheet), choice.kind, here)
    if (gate) narrowed = intersectAudience(narrowed, gate)
    const there = otherPage.data
    if (other && there?.dm) {
      narrowed = intersectAudience(narrowed, there.dm.effectiveAudience)
      const otherGate = relationGate(
        there.kind,
        sheetData(there.sheet),
        choice.kind,
        here === 'source' ? 'target' : 'source',
      )
      if (otherGate) narrowed = intersectAudience(narrowed, otherGate)
    }
    return narrowed
  })()
  /** The draft audience as players would get it once saved. */
  const effective = container ? intersectAudience(audience, container) : audience

  // A note is seen by those who see both it and the relation; shared secrets default to DM only.
  const noteEffective = (key: NoteKey) => {
    const own = notes[key].audience ?? (key === 'sharedSecrets' ? DM_ONLY : undefined)
    return own ? intersectAudience(own, effective) : effective
  }

  const meta = choice ? relationMeta(choice.kind) : undefined
  const otherKinds: readonly PageKind[] | undefined = (() => {
    if (!meta || !choice) return undefined
    const endpoints = choice.direction === 'outgoing' ? meta.targets : meta.sources
    const presetKinds = preset && preset.other !== 'any' ? preset.other.only : undefined
    const allowed =
      endpoints === 'any'
        ? presetKinds
        : endpoints.only.filter((kind) => !presetKinds || presetKinds.includes(kind))
    if (meta.targetRule === 'sameKind') return [page.kind]
    return allowed
  })()

  const notesBody = (): RelationNotes => {
    const body: Record<string, NoteSlot> = {}
    for (const key of NOTE_KEYS) {
      const slot = notes[key]
      const value = slot.value?.trim() ? slot.value : undefined
      if (value !== undefined || slot.audience)
        body[key] = { ...(value ? { value } : {}), ...(slot.audience ? { audience: slot.audience } : {}) }
    }
    return body
  }

  const save = useMutation({
    mutationFn: async () => {
      const custom = choice?.kind === 'custom'
      const labels = custom
        ? outgoing
          ? { customLabel: myLabel, customInverse: theirLabel }
          : { customLabel: theirLabel, customInverse: myLabel }
        : {}
      const attitudes = outgoing
        ? { attitudeForward: toward ?? null, attitudeBackward: from ?? null }
        : { attitudeForward: from ?? null, attitudeBackward: toward ?? null }
      const content = {
        descriptor: descriptor.trim() ? descriptor : null,
        ...attitudes,
        since: since ?? null,
        until: until ?? null,
        notes: notesBody(),
        audience,
      }
      if (relation && dm) {
        return updateRelation(relation.id, {
          version: dm.version,
          ...content,
          ...(custom ? labels : {}),
          // Another kind or direction: the labels and attitudes above already read from it.
          ...(reshaped && choice
            ? { kind: choice.kind, sourcePageId: outgoing ? page.id : relation.other.id }
            : {}),
        })
      }
      if (!choice || !other) throw new Error('choose a kind and a page')
      return createRelation({
        sourcePageId: outgoing ? page.id : other.id,
        targetPageId: outgoing ? other.id : page.id,
        kind: choice.kind,
        ...labels,
        descriptor: content.descriptor,
        attitudeForward: content.attitudeForward,
        attitudeBackward: content.attitudeBackward,
        since: content.since,
        until: content.until,
        notes: content.notes,
        audience,
      })
    },
    onSuccess: () => {
      contentChanged(queryClient)
      onSaved?.()
      onClose()
    },
  })
  const error = save.error ? toMessage(save.error) : undefined

  const submit = (event: FormEvent) => {
    event.preventDefault()
    save.mutate()
  }

  const attitude = (
    label: string,
    value: number | undefined,
    onChange: (value: number | undefined) => void,
  ) => (
    <label className="flex flex-col gap-1 text-sm font-medium">
      {label}
      <select
        className="h-9 rounded-sm border border-control-border bg-surface px-2 text-sm font-normal"
        value={value === undefined ? '' : String(value)}
        onChange={(event) => onChange(event.target.value === '' ? undefined : Number(event.target.value))}
      >
        <option value="">{t('sheet.none')}</option>
        {[3, 2, 1, 0, -1, -2, -3].map((step) => (
          <option key={step} value={step}>
            {t(ATTITUDE_KEYS[step + 3] ?? 'relation.attitude.plus0')}
          </option>
        ))}
      </select>
    </label>
  )

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent
        title={relation ? t('relation.editTitle') : t('relation.addTitle')}
        {...(returnFocusTo ? { returnFocusTo } : {})}
      >
        <form onSubmit={submit} className="flex max-h-[70vh] flex-col gap-4 overflow-y-auto pr-1" noValidate>
          {error ? <Alert tone="error">{error.message}</Alert> : null}
          <label className="flex flex-col gap-1 text-sm font-medium">
            {t('relation.kind')}
            <select
              className="h-10 rounded-sm border border-control-border bg-surface px-2 text-sm font-normal"
              value={shown ? optionKey(shown.kind, shown.direction) : ''}
              onChange={(event) => {
                const [kind, direction] = event.target.value.split(':') as [RelationKind, Direction]
                // Back to the stored kind: keep its stored direction (a symmetric one may be
                // stored from the other end).
                const stored =
                  relation && kind === relation.kind && (direction === relation.direction || oneOption(kind))
                setChoice(
                  stored ? { kind: relation.kind, direction: relation.direction } : { kind, direction },
                )
                // A picked page may not fit the new kind; a stored relation keeps its pages.
                if (!relation) setOther(undefined)
              }}
            >
              {PANEL_GROUPS.map((group) => {
                const inGroup = options.filter((option) => relationMeta(option.kind).group === group)
                return inGroup.length ? (
                  <optgroup key={group} label={text.panelGroup(group)}>
                    {inGroup.map((option) => (
                      <option
                        key={optionKey(option.kind, option.direction)}
                        value={optionKey(option.kind, option.direction)}
                      >
                        {option.kind === 'custom'
                          ? t('relation.customKind')
                          : text.relation(option.kind, option.direction)}
                      </option>
                    ))}
                  </optgroup>
                ) : null
              })}
            </select>
          </label>
          {relation ? (
            <p className="text-sm">
              {t('relation.with')} <strong>{relation.other.title}</strong>
            </p>
          ) : (
            <PagePicker
              label={t('relation.otherPage')}
              kinds={otherKinds}
              exclude={page.id}
              value={other}
              onChange={setOther}
            />
          )}
          {choice?.kind === 'custom' ? (
            <div className="grid gap-3 sm:grid-cols-2">
              <Field label={t('relation.myLabel')}>
                <Input value={myLabel} maxLength={60} onChange={(event) => setMyLabel(event.target.value)} />
              </Field>
              <Field label={t('relation.theirLabel')}>
                <Input
                  value={theirLabel}
                  maxLength={60}
                  onChange={(event) => setTheirLabel(event.target.value)}
                />
              </Field>
            </div>
          ) : null}
          <Field label={t('relation.descriptor')} hint={t('relation.descriptorHint')}>
            <Input
              id={ids.descriptor}
              value={descriptor}
              maxLength={100}
              onChange={(event) => setDescriptor(event.target.value)}
            />
          </Field>
          <div className="grid gap-3 sm:grid-cols-2">
            {attitude(t('relation.towardOther'), toward, setToward)}
            {attitude(t('relation.fromOther'), from, setFrom)}
          </div>
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="flex flex-col gap-1">
              <span id={ids.since} className="text-sm font-medium">
                {t('relation.since')}
              </span>
              <WorldDateInput
                value={since}
                onChange={(value) => setSince(value as InWorldDate | undefined)}
                labelledBy={ids.since}
              />
            </div>
            <div className="flex flex-col gap-1">
              <span id={ids.until} className="text-sm font-medium">
                {t('relation.until')}
              </span>
              <WorldDateInput
                value={until}
                onChange={(value) => setUntil(value as InWorldDate | undefined)}
                labelledBy={ids.until}
              />
            </div>
          </div>
          <fieldset className="flex flex-col gap-3">
            <legend className="mb-1 text-sm font-medium">{t('relation.notes')}</legend>
            {NOTE_KEYS.map((key) => (
              <div key={key} className="flex flex-col gap-1">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-sm">{text.note(key)}</span>
                  <SlotAudience
                    label={t('relation.noteAudience', { note: text.note(key) })}
                    value={notes[key].audience}
                    onChange={(value) =>
                      setNotes((current) => ({
                        ...current,
                        [key]: {
                          ...current[key],
                          ...(value ? { audience: value } : { audience: undefined }),
                        },
                      }))
                    }
                    players={players}
                    names={names}
                    effective={noteEffective(key)}
                    dmDefault={key === 'sharedSecrets'}
                    inheritLabel={t('relation.sameAsRelation')}
                  />
                </div>
                <textarea
                  aria-label={text.note(key)}
                  className="min-h-14 rounded-sm border border-control-border bg-surface px-2 py-1.5 text-sm"
                  maxLength={4000}
                  value={notes[key].value ?? ''}
                  onChange={(event) =>
                    setNotes((current) => ({
                      ...current,
                      [key]: { ...current[key], value: event.target.value },
                    }))
                  }
                />
              </div>
            ))}
          </fieldset>
          <AudienceControl
            legend={t('relation.audience')}
            value={audience}
            players={players}
            onChange={setAudience}
            effective={effective}
          />
          <div className="flex justify-end gap-2">
            <Button type="button" variant="secondary" onClick={onClose}>
              {t('common.cancel')}
            </Button>
            <Button type="submit" variant="primary" disabled={save.isPending || (!relation && !other)}>
              {relation ? t('common.save') : t('relation.add')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  )
}
