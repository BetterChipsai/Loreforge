import { useQuery } from '@tanstack/react-query'
import type { JSONContent } from '@tiptap/core'
import { X } from 'lucide-react'
import { type KeyboardEvent, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { mapsQuery } from '@/api/maps'
import type { User } from '@/api/users'
import { useViewerScope } from '@/api/viewer'
import { Input } from '@/components/ui/input'
import type { EditorEnvironment } from '@/editor/context'
import { RichTextEditor } from '@/editor/RichTextEditor'
import { useErrorMessage } from '@/lib/errors'

import type { FieldMeta, PageKind } from '../meta'
import { useKindText } from '../text'
import { WorldDateInput } from './DateInput'
import type { Choice } from './values'

const OTHER = '__other'
const control = 'h-9 rounded-sm border border-control-border bg-surface px-2 text-sm'

export interface FieldInputProps {
  kind: PageKind
  field: FieldMeta
  value: unknown
  onChange: (value: unknown) => void
  /** The id of the field's visible label. */
  labelledBy: string
  players: User[]
  env: EditorEnvironment
  onQuickCreate: (title: string) => Promise<{ id: string; title: string }>
  /** The page's universe, whose maps a map field offers. */
  universeId?: string | undefined
}

/** The editor for one field, by its type (SPEC §6 field types). */
export function FieldInput(props: FieldInputProps) {
  const { field, value, onChange, labelledBy } = props
  switch (field.type) {
    case 'text':
      return (
        <Input
          aria-labelledby={labelledBy}
          value={typeof value === 'string' ? value : ''}
          maxLength={field.max}
          onChange={(event) => onChange(event.target.value)}
        />
      )
    case 'longText':
      return (
        <textarea
          aria-labelledby={labelledBy}
          className="min-h-20 rounded-sm border border-control-border bg-surface px-3 py-2 text-sm"
          value={typeof value === 'string' ? value : ''}
          maxLength={field.max}
          onChange={(event) => onChange(event.target.value)}
        />
      )
    case 'richText':
      return <RichTextInput {...props} />
    case 'number':
      return (
        <Input
          aria-labelledby={labelledBy}
          type="number"
          inputMode="numeric"
          step={1}
          value={typeof value === 'number' ? String(value) : ''}
          onChange={(event) => {
            const parsed = Number.parseInt(event.target.value, 10)
            onChange(Number.isNaN(parsed) ? undefined : parsed)
          }}
        />
      )
    case 'select':
      return <SelectInput {...props} />
    case 'multiSelect':
      return <MultiSelectInput {...props} />
    case 'list':
      return <ListInput {...props} />
    case 'date':
      return <WorldDateInput value={props.value} onChange={props.onChange} labelledBy={props.labelledBy} />
    case 'realDate':
      return (
        <Input
          aria-labelledby={labelledBy}
          type="date"
          value={typeof value === 'string' ? value : ''}
          onChange={(event) => onChange(event.target.value || undefined)}
        />
      )
    case 'account':
      return <AccountInput {...props} />
    case 'accounts':
      return <AccountsInput {...props} />
    case 'map':
      return <MapInput {...props} />
  }
}

/**
 * A map of the page's universe (SPEC §6.2, §6.3 "main map"), stored as its id. A stored map that
 * is gone stays chosen, marked unavailable, until the DM picks another.
 */
function MapInput({ value, onChange, labelledBy, universeId }: FieldInputProps) {
  const { t } = useTranslation()
  const { t: tv } = useTranslation('mapViewer')
  const toMessage = useErrorMessage()
  const scope = useViewerScope()
  const hintId = useId()
  const maps = useQuery({ ...mapsQuery(scope, universeId ?? ''), enabled: Boolean(universeId) })
  const list = maps.data ?? []
  const chosen = typeof value === 'string' ? value : ''
  const listed = list.some((map) => map.id === chosen)
  const hint = maps.isLoadingError
    ? toMessage(maps.error).message
    : maps.isSuccess && list.length === 0
      ? tv('field.noMaps')
      : undefined
  return (
    <div className="flex flex-col gap-1.5">
      <select
        aria-labelledby={labelledBy}
        aria-describedby={hint ? hintId : undefined}
        className={control}
        value={chosen}
        onChange={(event) => onChange(event.target.value || undefined)}
      >
        <option value="">{t('sheet.none')}</option>
        {list.map((map) => (
          <option key={map.id} value={map.id}>
            {map.title}
          </option>
        ))}
        {chosen && !listed ? (
          <option value={chosen}>{maps.isSuccess ? tv('field.unavailable') : tv('field.loading')}</option>
        ) : null}
      </select>
      {hint ? (
        <p id={hintId} className={maps.isLoadingError ? 'text-sm text-wax' : 'text-sm text-muted'}>
          {hint}
        </p>
      ) : null}
    </div>
  )
}

function RichTextInput({ kind, field, value, onChange, labelledBy, env, onQuickCreate }: FieldInputProps) {
  const text = useKindText()
  const prompt = text.fieldPrompt(kind, field.key)
  return (
    <RichTextEditor
      content={value as JSONContent | undefined}
      labelledBy={labelledBy}
      env={env}
      onQuickCreate={onQuickCreate}
      onChange={onChange}
      toolbarClassName="top-[6.5rem]"
      {...(prompt ? { placeholder: prompt } : {})}
    />
  )
}

function SelectInput({ kind, field, value, onChange, labelledBy }: FieldInputProps) {
  const { t } = useTranslation()
  const text = useKindText()
  const choice = value as Choice | undefined
  const [otherOpen, setOtherOpen] = useState(choice !== undefined && 'other' in choice)
  const ownId = useId()
  const selected = choice === undefined ? (otherOpen ? OTHER : '') : 'key' in choice ? choice.key : OTHER
  const option = (key: string) => (
    <option key={key} value={key}>
      {text.option(kind, field.key, key)}
    </option>
  )
  return (
    <div className="flex flex-col gap-2">
      <select
        aria-labelledby={labelledBy}
        className={control}
        value={selected}
        onChange={(event) => {
          const next = event.target.value
          setOtherOpen(next === OTHER)
          if (next === OTHER) onChange(choice && 'other' in choice ? choice : undefined)
          else onChange(next ? { key: next } : undefined)
        }}
      >
        <option value="">{t('sheet.none')}</option>
        {field.optionGroups?.length
          ? field.optionGroups.map((group) => (
              <optgroup key={group.key} label={text.optionGroup(kind, field.key, group.key)}>
                {group.options.map(option)}
              </optgroup>
            ))
          : (field.options ?? []).map(option)}
        {field.custom ? <option value={OTHER}>{t('sheet.other')}</option> : null}
      </select>
      {field.custom && selected === OTHER ? (
        <>
          {/* Named with the field ("Type Your own value"), so each custom value is told apart. */}
          <span id={ownId} className="sr-only">
            {t('sheet.otherValue')}
          </span>
          <Input
            aria-labelledby={`${labelledBy} ${ownId}`}
            placeholder={t('sheet.otherValue')}
            maxLength={100}
            value={choice && 'other' in choice ? choice.other : ''}
            onChange={(event) => onChange(event.target.value ? { other: event.target.value } : undefined)}
          />
        </>
      ) : null}
    </div>
  )
}

function Chips({
  items,
  onRemove,
}: {
  items: { key: string; label: string }[]
  onRemove: (key: string) => void
}) {
  const { t } = useTranslation()
  if (items.length === 0) return null
  return (
    <ul className="flex flex-wrap gap-1.5">
      {items.map((item) => (
        <li
          key={item.key}
          className="inline-flex items-center gap-1 rounded-sm border border-line py-0.5 pr-0.5 pl-1.5 text-xs"
        >
          {item.label}
          <button
            type="button"
            className="rounded-sm p-0.5 hover:bg-ink/8"
            aria-label={t('sheet.remove', { item: item.label })}
            onClick={() => onRemove(item.key)}
          >
            <X className="size-3" aria-hidden />
          </button>
        </li>
      ))}
    </ul>
  )
}

/** Adds items by typing (Enter or comma), with suggestions. */
function ChipEntry({
  labelledBy,
  suggestions,
  onAdd,
  maxLength,
}: {
  labelledBy: string
  suggestions: string[]
  onAdd: (text: string) => void
  maxLength: number
}) {
  const listId = useId()
  const [draft, setDraft] = useState('')
  const add = () => {
    const value = draft.trim().replace(/,$/, '').trim()
    if (value) onAdd(value)
    setDraft('')
  }
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Enter' || event.key === ',') {
      event.preventDefault()
      add()
    }
  }
  return (
    <>
      <Input
        aria-labelledby={labelledBy}
        list={suggestions.length ? listId : undefined}
        value={draft}
        maxLength={maxLength}
        onChange={(event) => setDraft(event.target.value)}
        onKeyDown={onKeyDown}
        onBlur={add}
      />
      {suggestions.length ? (
        <datalist id={listId}>
          {suggestions.map((suggestion) => (
            <option key={suggestion} value={suggestion} />
          ))}
        </datalist>
      ) : null}
    </>
  )
}

function MultiSelectInput({ kind, field, value, onChange, labelledBy }: FieldInputProps) {
  const text = useKindText()
  const choices = (value as Choice[] | undefined) ?? []
  const options = field.options ?? []
  const label = (choice: Choice) =>
    'key' in choice ? text.option(kind, field.key, choice.key) : choice.other
  const id = (choice: Choice) => ('key' in choice ? `key:${choice.key}` : `other:${choice.other}`)
  const set = (next: Choice[]) => onChange(next.length ? next : undefined)

  if (!field.custom && options.length <= 16) {
    const chosen = new Set(choices.map(id))
    return (
      <fieldset aria-labelledby={labelledBy} className="flex flex-wrap gap-x-4 gap-y-1.5">
        {options.map((key) => (
          <label key={key} className="inline-flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              className="size-4 accent-[var(--verdigris)]"
              checked={chosen.has(`key:${key}`)}
              onChange={(event) =>
                set(
                  event.target.checked
                    ? [...choices, { key }]
                    : choices.filter((choice) => id(choice) !== `key:${key}`),
                )
              }
            />
            {text.option(kind, field.key, key)}
          </label>
        ))}
      </fieldset>
    )
  }

  const byLabel = new Map(options.map((key) => [text.option(kind, field.key, key).toLowerCase(), key]))
  const add = (typed: string) => {
    const key = byLabel.get(typed.toLowerCase()) ?? (options.includes(typed) ? typed : undefined)
    const choice: Choice | undefined = key ? { key } : field.custom ? { other: typed } : undefined
    if (choice && !choices.some((existing) => id(existing) === id(choice))) set([...choices, choice])
  }
  return (
    <div className="flex flex-col gap-2">
      <Chips
        items={choices.map((choice) => ({ key: id(choice), label: label(choice) }))}
        onRemove={(key) => set(choices.filter((choice) => id(choice) !== key))}
      />
      <ChipEntry
        labelledBy={labelledBy}
        suggestions={options.map((key) => text.option(kind, field.key, key))}
        onAdd={add}
        maxLength={100}
      />
    </div>
  )
}

function ListInput({ value, onChange, labelledBy }: FieldInputProps) {
  const items = (value as string[] | undefined) ?? []
  const set = (next: string[]) => onChange(next.length ? next : undefined)
  return (
    <div className="flex flex-col gap-2">
      <Chips
        items={items.map((item) => ({ key: item, label: item }))}
        onRemove={(key) => set(items.filter((item) => item !== key))}
      />
      <ChipEntry
        labelledBy={labelledBy}
        suggestions={[]}
        onAdd={(item) => {
          if (!items.includes(item)) set([...items, item])
        }}
        maxLength={200}
      />
    </div>
  )
}

function AccountInput({ value, onChange, labelledBy, players }: FieldInputProps) {
  const { t } = useTranslation()
  return (
    <select
      aria-labelledby={labelledBy}
      className={control}
      value={typeof value === 'string' ? value : ''}
      onChange={(event) => onChange(event.target.value || undefined)}
    >
      <option value="">{t('sheet.none')}</option>
      {players.map((player) => (
        <option key={player.id} value={player.id}>
          {player.displayName}
        </option>
      ))}
    </select>
  )
}

function AccountsInput({ value, onChange, labelledBy, players }: FieldInputProps) {
  const { t } = useTranslation()
  const chosen = new Set((value as string[] | undefined) ?? [])
  if (players.length === 0) return <p className="text-sm text-muted">{t('audience.noPlayers')}</p>
  return (
    <fieldset aria-labelledby={labelledBy} className="flex flex-wrap gap-x-4 gap-y-1.5">
      {players.map((player) => (
        <label key={player.id} className="inline-flex items-center gap-2 text-sm">
          <input
            type="checkbox"
            className="size-4 accent-[var(--verdigris)]"
            checked={chosen.has(player.id)}
            onChange={(event) => {
              const next = new Set(chosen)
              if (event.target.checked) next.add(player.id)
              else next.delete(player.id)
              onChange(next.size ? [...next].sort() : undefined)
            }}
          />
          {player.displayName}
        </label>
      ))}
    </fieldset>
  )
}
