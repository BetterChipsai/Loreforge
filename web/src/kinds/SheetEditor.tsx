import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Pencil, Plus, X } from 'lucide-react'
import { type KeyboardEvent, type ReactNode, useContext, useEffect, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type Audience, contentChanged, type PageView, pageHref } from '@/api/content'
import { deleteRelation, type RelationView } from '@/api/relations'
import type { User } from '@/api/users'
import { SealLabel } from '@/components/audience'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import type { EditorEnvironment } from '@/editor/context'
import { UploadingContext } from '@/editor/uploading'
import { cn } from '@/lib/cn'
import { useErrorMessage } from '@/lib/errors'

import { FieldInput } from './fields/FieldInput'
import { SlotAudience } from './fields/SlotAudience'
import {
  conditionFor,
  type FieldMeta,
  groupEntries,
  type GroupMeta,
  kindMeta,
  type PageKind,
  type RelationFieldMeta,
} from './meta'
import { kindModule } from './registry'
import { useRelationLabel } from './relations/label'
import { RelationDialog } from './relations/RelationDialog'
import { relationsOf } from './relations/select'
import {
  conditionMet,
  effectiveAudience,
  narrowingCondition,
  type SheetData,
  sectionAudience,
  slotOf,
  withSectionAudience,
  withSlot,
} from './sheet'
import { useKindText } from './text'

const MORE = '__more'

export interface SheetEditorProps {
  kind: PageKind
  sheet: SheetData
  onChange: (sheet: SheetData) => void
  /** The page's effective audience (page ∩ universe) from the draft. */
  pageEffective: Audience
  players: User[]
  names: Map<string, string>
  env: EditorEnvironment
  onQuickCreate: (title: string) => Promise<{ id: string; title: string }>
  /** The live page (relations change without touching the page's version, ADR-078). */
  livePage: PageView | undefined
  /** A failed save's field (`sheet.<group>.<field>`) and message. */
  error?: { field: string; message: string } | undefined
}

/**
 * The sheet in edit mode (SPEC §6): section groups as tabs, each prompt its own editor (mounted
 * only while its tab is open, or hidden while it still uploads images), and an audience control on
 * every section and field.
 */
export function SheetEditor(props: SheetEditorProps) {
  const { t } = useTranslation()
  const text = useKindText()
  const { kind, sheet, error } = props
  // Images still uploading, per tab: the images go into their editor once stored, so a tab left
  // meanwhile stays mounted, hidden, until they're in.
  const countUploads = useContext(UploadingContext)
  const [uploads, setUploads] = useState<Record<string, number>>({})
  const meta = kindMeta(kind)
  const primary = kindModule(kind).primaryGroups?.(sheet)
  const tabs = meta.groups.filter((group) => !primary || primary.includes(group.key) || group.dmOnly)
  const more = primary ? meta.groups.filter((group) => !group.dmOnly && !primary.includes(group.key)) : []
  const errorGroup = error?.field.startsWith('sheet.') ? error.field.split('.')[1] : undefined
  const [chosen, setChosen] = useState<string | undefined>(undefined)
  // A new save error in another tab opens that tab (derived during render). Compared by value:
  // the caller builds a new object on every render, and the same error must not pull the DM back
  // each time they type elsewhere.
  const [errorShown, setErrorShown] = useState(error)
  if (errorShown?.field !== error?.field || errorShown?.message !== error?.message) {
    setErrorShown(error)
    if (errorGroup) setChosen(more.some((group) => group.key === errorGroup) ? MORE : errorGroup)
  }
  const active = chosen ?? tabs[0]?.key
  const ids = { list: useId() }
  const tabButtons = useRef(new Map<string, HTMLButtonElement>())
  if (meta.groups.length === 0) return null

  // The tabs pattern (WAI-ARIA APG): one tab in the Tab order, arrows, Home and End move between
  // tabs and open them.
  const keys = [...tabs.map((group) => group.key), ...(more.length ? [MORE] : [])]
  const moves: Record<string, ((index: number) => number) | undefined> = {
    ArrowRight: (index) => (index + 1) % keys.length,
    ArrowLeft: (index) => (index - 1 + keys.length) % keys.length,
    Home: () => 0,
    End: () => keys.length - 1,
  }
  const onTabKey = (event: KeyboardEvent<HTMLButtonElement>) => {
    const move = moves[event.key]
    const key = move ? keys[move(keys.indexOf(active ?? ''))] : undefined
    if (key === undefined) return
    event.preventDefault()
    setChosen(key)
    tabButtons.current.get(key)?.focus()
  }

  const tab = (key: string, label: string) => (
    <button
      key={key}
      ref={(button) => {
        if (button) tabButtons.current.set(key, button)
        else tabButtons.current.delete(key)
      }}
      type="button"
      role="tab"
      id={`${ids.list}-${key}`}
      aria-selected={active === key}
      aria-controls={active === key ? `${ids.list}-${key}-panel` : undefined}
      tabIndex={active === key ? 0 : -1}
      className={cn(
        'rounded-t-sm border-b-2 px-3 py-1.5 text-sm',
        active === key ? 'border-verdigris font-medium' : 'border-transparent text-muted hover:text-ink',
      )}
      onClick={() => setChosen(key)}
      onKeyDown={onTabKey}
    >
      {label}
    </button>
  )
  const panel = (key: string, children: ReactNode) =>
    active === key || uploads[key] ? (
      <UploadingContext.Provider
        key={key}
        value={(change) => {
          setUploads((counts) => ({ ...counts, [key]: (counts[key] ?? 0) + change }))
          countUploads(change)
        }}
      >
        <div
          role="tabpanel"
          id={`${ids.list}-${key}-panel`}
          aria-labelledby={`${ids.list}-${key}`}
          hidden={active !== key}
          className="pt-4"
        >
          {children}
        </div>
      </UploadingContext.Provider>
    ) : null

  return (
    <section aria-label={t('sheet.editorLabel', { kind: text.kindName(kind) })} className="flex flex-col">
      <div
        role="tablist"
        aria-label={t('sheet.groups')}
        className="flex flex-wrap gap-1 border-b border-line"
      >
        {tabs.map((group) => tab(group.key, text.group(kind, group.key)))}
        {more.length ? tab(MORE, t('sheet.morePrompts')) : null}
      </div>
      {tabs.map((group) => panel(group.key, <GroupEditor {...props} group={group} />))}
      {more.length
        ? panel(
            MORE,
            <div className="flex flex-col gap-8">
              {more.map((group) => (
                <div key={group.key}>
                  <h3 className="mb-2 font-serif text-lg font-semibold">{text.group(kind, group.key)}</h3>
                  <GroupEditor {...props} group={group} />
                </div>
              ))}
            </div>,
          )
        : null}
    </section>
  )
}

function GroupEditor(props: SheetEditorProps & { group: GroupMeta }) {
  const { t } = useTranslation()
  const text = useKindText()
  const { kind, group, sheet, onChange, pageEffective, players, names } = props
  const sectionEffective = effectiveAudience(kind, sheet, pageEffective, group.key)
  const condition = conditionFor(kind, group.key)
  const narrowing = narrowingCondition(kind, sheet, pageEffective, group.key)
  const order = groupEntries(kind, group.key)

  return (
    <div className="flex flex-col gap-5">
      {group.dmOnly ? (
        <p className="text-sm text-muted">{t('sheet.dmGroup')}</p>
      ) : (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <SealLabel
            audience={sectionAudience(sheet, group.key) ?? pageEffective}
            effective={sectionEffective}
            names={names}
          />
          <SlotAudience
            label={t('sheet.sectionAudience', { group: text.group(kind, group.key) })}
            value={sectionAudience(sheet, group.key)}
            onChange={(audience) => onChange(withSectionAudience(sheet, group.key, audience))}
            players={players}
            names={names}
            effective={sectionEffective}
            inheritLabel={t('sheet.sameAsPage')}
          />
        </div>
      )}
      {condition && !conditionMet(kind, sheet, group.key) ? (
        <Alert>
          {t('sheet.conditionHint', {
            field: text.fieldLabel(kind, condition.when[1]),
            value: text.option(kind, condition.when[1], condition.equals),
          })}
        </Alert>
      ) : narrowing ? (
        <Alert>{t('sheet.conditionNarrowed', { field: text.fieldLabel(kind, narrowing.when[1]) })}</Alert>
      ) : null}
      {order.map((item) =>
        'field' in item ? (
          <FieldEditor key={item.field.key} {...props} field={item.field} />
        ) : (
          <RelationFieldEditor key={item.relation.key} {...props} field={item.relation} />
        ),
      )}
    </div>
  )
}

function FieldEditor(props: SheetEditorProps & { group: GroupMeta; field: FieldMeta }) {
  const { t } = useTranslation()
  const text = useKindText()
  const { kind, group, field, sheet, onChange, pageEffective, players, names, env, error } = props
  const labelId = useId()
  const slot = slotOf(sheet, group.key, field.key)
  const effective = effectiveAudience(kind, sheet, pageEffective, group.key, field)
  const fieldError = error?.field === `sheet.${group.key}.${field.key}` ? error.message : undefined
  // A field-level condition (a player character's account) explains itself while closed.
  const condition = conditionFor(kind, group.key, field.key)
  const closed = condition?.field === field.key && !conditionMet(kind, sheet, group.key, field.key)
  // Met, but players see it only if they can see the deciding field.
  const narrowing = group.dmOnly
    ? undefined
    : narrowingCondition(kind, sheet, pageEffective, group.key, field)
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span id={labelId} className="text-sm font-medium">
          {text.fieldLabel(kind, field.key)}
        </span>
        {group.dmOnly ? null : (
          <SlotAudience
            label={t('sheet.fieldAudience', { field: text.fieldLabel(kind, field.key) })}
            value={slot?.audience}
            onChange={(audience) => onChange(withSlot(sheet, group.key, field.key, { ...slot, audience }))}
            players={players}
            names={names}
            effective={effective}
            dmDefault={field.defaultAudience === 'dm'}
            inheritLabel={t('sheet.sameAsSection')}
          />
        )}
      </div>
      {closed ? (
        <p className="text-xs text-muted">
          {t('sheet.conditionHint', {
            field: text.fieldLabel(kind, condition.when[1]),
            value: text.option(kind, condition.when[1], condition.equals),
          })}
        </p>
      ) : narrowing ? (
        <p className="text-xs text-muted">
          {t('sheet.conditionNarrowed', { field: text.fieldLabel(kind, narrowing.when[1]) })}
        </p>
      ) : null}
      <FieldInput
        kind={kind}
        field={field}
        value={slot?.value}
        onChange={(value) => onChange(withSlot(sheet, group.key, field.key, { ...slot, value }))}
        labelledBy={labelId}
        players={players}
        env={{ ...env, pageEffective: effective }}
        onQuickCreate={props.onQuickCreate}
        // Map fields offer the maps of the page's universe, and name any other listed map.
        universeId={props.livePage?.universe.id}
        mapNames={new Map((props.livePage?.maps ?? []).map((map) => [map.id, map.title]))}
      />
      {fieldError ? (
        <p role="alert" className="text-sm text-wax">
          {fieldError}
        </p>
      ) : null}
    </div>
  )
}

/**
 * A relation-backed field (SPEC §5.3): its values are relation rows, added and removed right away
 * (relations never touch the page's version). Their audiences are the relations' own.
 */
function RelationFieldEditor(props: SheetEditorProps & { group: GroupMeta; field: RelationFieldMeta }) {
  const { t } = useTranslation()
  const text = useKindText()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const relationLabel = useRelationLabel()
  const { kind, field, livePage, players, names } = props
  const fieldLabel = text.fieldLabel(kind, field.key)
  const [adding, setAdding] = useState(false)
  const [editing, setEditing] = useState<RelationView | undefined>(undefined)
  const [deleting, setDeleting] = useState<RelationView | undefined>(undefined)
  // Takes focus when the control that had it goes away (a removed row, an Add button now full).
  const label = useRef<HTMLSpanElement>(null)
  const addButton = useRef<HTMLButtonElement>(null)
  // The button that opened the edit dialog, so focus returns to it.
  const editButton = useRef<HTMLButtonElement | null>(null)
  // Where the delete dialog returns focus: its remove button, or the label once deleted.
  const focusAfterDelete = useRef<HTMLElement | null>(null)
  const relations: RelationView[] = livePage ? relationsOf(field, livePage.relations ?? []) : []
  // Relations have no revisions or trash (ADR-078): removing one asks first, as in the panel.
  const remove = useMutation({
    mutationFn: (id: string) => deleteRelation(id),
    onSuccess: () => {
      focusAfterDelete.current = label.current
      setDeleting(undefined)
    },
    onSettled: () => contentChanged(queryClient),
  })
  const full = field.max !== null && relations.length >= field.max
  // A relation just added may fill the field: its Add button, focused again, then goes away.
  const added = useRef(false)
  const count = relations.length
  useEffect(() => {
    if (!added.current || count === 0) return
    added.current = false
    const focused = document.activeElement
    if (full && (!focused || focused === document.body || !focused.isConnected)) label.current?.focus()
  }, [count, full])
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span ref={label} tabIndex={-1} className="text-sm font-medium">
          {fieldLabel}
        </span>
        {livePage && !full ? (
          <Button
            ref={addButton}
            variant="ghost"
            size="sm"
            className="h-7 text-xs"
            aria-label={t('sheet.addRelationTo', { field: fieldLabel })}
            onClick={() => setAdding(true)}
          >
            <Plus aria-hidden />
            {t('relation.add')}
          </Button>
        ) : null}
      </div>
      {relations.length === 0 ? (
        <p className="text-sm text-muted">{t('sheet.noRelations')}</p>
      ) : (
        <ul className="flex flex-col gap-1">
          {relations.map((relation) => (
            <li key={relation.id} className="flex flex-wrap items-center justify-between gap-2 text-sm">
              <span>
                <Link {...pageHref(relation.other)} className="underline-offset-2 hover:underline">
                  {relation.other.title}
                </Link>
                {relation.descriptor ? <span className="text-muted"> · {relation.descriptor}</span> : null}
              </span>
              <span className="flex items-center gap-2">
                {relation.dm ? (
                  <SealLabel
                    audience={relation.dm.audience}
                    effective={relation.dm.effectiveAudience}
                    names={names}
                  />
                ) : null}
                {/* Its audience is the relation's own (ADR-023): change it in the relation's dialog. */}
                <button
                  type="button"
                  className="rounded-sm p-1 hover:bg-ink/8"
                  aria-label={t('sheet.editRelation', { page: relation.other.title })}
                  onClick={(event) => {
                    editButton.current = event.currentTarget
                    setEditing(relation)
                  }}
                >
                  <Pencil className="size-3.5" aria-hidden />
                </button>
                <button
                  type="button"
                  className="rounded-sm p-1 hover:bg-ink/8"
                  aria-label={t('sheet.removeRelation', { page: relation.other.title })}
                  onClick={(event) => {
                    focusAfterDelete.current = event.currentTarget
                    remove.reset()
                    setDeleting(relation)
                  }}
                >
                  <X className="size-3.5" aria-hidden />
                </button>
              </span>
            </li>
          ))}
        </ul>
      )}
      <ConfirmDialog
        open={deleting !== undefined}
        onOpenChange={(open) => {
          if (!open) setDeleting(undefined)
        }}
        title={
          deleting
            ? t('relation.deleteTitle', { label: relationLabel(deleting), page: deleting.other.title })
            : ''
        }
        description={t('relation.deleteBody')}
        confirmLabel={t('relation.delete')}
        pending={remove.isPending}
        error={remove.error ? toMessage(remove.error).message : undefined}
        returnFocusTo={focusAfterDelete}
        onConfirm={() => {
          if (deleting) remove.mutate(deleting.id)
        }}
      />
      {editing && livePage ? (
        <RelationDialog
          page={livePage}
          relation={editing}
          players={players}
          names={names}
          onClose={() => setEditing(undefined)}
          returnFocusTo={editButton}
        />
      ) : null}
      {adding && livePage ? (
        <RelationDialog
          page={livePage}
          preset={{
            kinds: field.kinds,
            direction: field.side === 'source' ? 'outgoing' : 'incoming',
            other: field.other,
          }}
          players={players}
          names={names}
          onClose={() => setAdding(false)}
          onSaved={() => {
            added.current = true
          }}
          returnFocusTo={addButton}
        />
      ) : null}
    </div>
  )
}
