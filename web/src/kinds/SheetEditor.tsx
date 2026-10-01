import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Pencil, Plus, X } from 'lucide-react'
import { type ReactNode, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type Audience, contentChanged, type PageView, pageHref } from '@/api/content'
import { deleteRelation, type RelationView } from '@/api/relations'
import type { User } from '@/api/users'
import { SealLabel } from '@/components/audience'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import type { EditorEnvironment } from '@/editor/context'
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
import { RelationDialog } from './relations/RelationDialog'
import { relationsOf } from './relations/select'
import {
  conditionMet,
  effectiveAudience,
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
 * only while its tab is open), and an audience control on every section and field.
 */
export function SheetEditor(props: SheetEditorProps) {
  const { t } = useTranslation()
  const text = useKindText()
  const { kind, sheet, error } = props
  const meta = kindMeta(kind)
  const primary = kindModule(kind).primaryGroups?.(sheet)
  const tabs = meta.groups.filter((group) => !primary || primary.includes(group.key) || group.dmOnly)
  const more = primary ? meta.groups.filter((group) => !group.dmOnly && !primary.includes(group.key)) : []
  const errorGroup = error?.field.startsWith('sheet.') ? error.field.split('.')[1] : undefined
  const [chosen, setChosen] = useState<string | undefined>(undefined)
  // A save error in another tab opens that tab (derived during render).
  const [errorShown, setErrorShown] = useState(error)
  if (errorShown !== error) {
    setErrorShown(error)
    if (errorGroup) setChosen(more.some((group) => group.key === errorGroup) ? MORE : errorGroup)
  }
  const active = chosen ?? tabs[0]?.key
  const ids = { list: useId() }
  if (meta.groups.length === 0) return null

  const tab = (key: string, label: string) => (
    <button
      key={key}
      type="button"
      role="tab"
      id={`${ids.list}-${key}`}
      aria-selected={active === key}
      aria-controls={`${ids.list}-${key}-panel`}
      className={cn(
        'rounded-t-sm border-b-2 px-3 py-1.5 text-sm',
        active === key ? 'border-verdigris font-medium' : 'border-transparent text-muted hover:text-ink',
      )}
      onClick={() => setChosen(key)}
    >
      {label}
    </button>
  )
  const panel = (key: string, children: ReactNode) =>
    active === key ? (
      <div
        role="tabpanel"
        id={`${ids.list}-${key}-panel`}
        aria-labelledby={`${ids.list}-${key}`}
        className="pt-4"
      >
        {children}
      </div>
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
  const { kind, field, livePage, players, names } = props
  const [adding, setAdding] = useState(false)
  const [editing, setEditing] = useState<RelationView | undefined>(undefined)
  const addButton = useRef<HTMLButtonElement>(null)
  // The button that opened the edit dialog, so focus returns to it.
  const editButton = useRef<HTMLButtonElement | null>(null)
  const relations: RelationView[] = livePage ? relationsOf(field, livePage.relations ?? []) : []
  const remove = useMutation({
    mutationFn: (id: string) => deleteRelation(id),
    onSettled: () => contentChanged(queryClient),
  })
  const full = field.max !== null && relations.length >= field.max
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-sm font-medium">{text.fieldLabel(kind, field.key)}</span>
        {livePage && !full ? (
          <Button
            ref={addButton}
            variant="ghost"
            size="sm"
            className="h-7 text-xs"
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
                  disabled={remove.isPending}
                  onClick={() => remove.mutate(relation.id)}
                >
                  <X className="size-3.5" aria-hidden />
                </button>
              </span>
            </li>
          ))}
        </ul>
      )}
      {remove.error ? <Alert tone="error">{toMessage(remove.error).message}</Alert> : null}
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
          returnFocusTo={addButton}
        />
      ) : null}
    </div>
  )
}
