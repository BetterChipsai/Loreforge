import '@/maps/maps.css'

import { ArrowDown, ArrowUp, Check, CircleAlert, LoaderCircle, UsersRound } from 'lucide-react'
import { Popover } from 'radix-ui'
import { type KeyboardEvent, type ReactNode, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import type { Audience } from '@/api/content'
import type { PinColor, PinIcon } from '@/api/maps'
import type { User } from '@/api/users'
import { SealLabel } from '@/components/audience'
import { RevealActions } from '@/components/RevealActions'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { cn } from '@/lib/cn'
import { PIN_COLORS, PIN_ICON_KEYS, PIN_ICONS, pinColorClass } from '@/maps/pinStyle'

/** A panel's heading, with room for something on the right (a save state). */
export function PanelHeading({
  id,
  children,
  aside,
}: {
  id: string
  children: ReactNode
  aside?: ReactNode
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-1">
      <h2 id={id} className="font-serif text-lg font-semibold">
        {children}
      </h2>
      {aside}
    </div>
  )
}

export type SaveState = 'saved' | 'pending' | 'saving' | 'error'

/** Whether the panel's changes are saved, announced politely. */
export function SaveIndicator({ state }: { state: SaveState }) {
  const { t } = useTranslation('mapSettings')
  return (
    <p role="status" className="flex items-center gap-1.5 text-sm text-muted">
      {state === 'saved' ? <Check className="size-4 text-verdigris" aria-hidden /> : null}
      {state === 'saving' ? <LoaderCircle className="size-4 animate-spin" aria-hidden /> : null}
      {state === 'error' ? <CircleAlert className="size-4 text-wax" aria-hidden /> : null}
      {t(`saveState.${state}`)}
    </p>
  )
}

/** A short error next to the thing it is about. */
export function InlineError({ children }: { children: ReactNode }) {
  return (
    <p role="alert" className="flex items-start gap-1.5 text-sm text-wax">
      <CircleAlert className="mt-0.5 size-4 shrink-0" aria-hidden />
      <span>{children}</span>
    </p>
  )
}

/**
 * Who can see a layer or group, sealed when not every player can (docs/DESIGN.md), with the
 * one-click reveals. `effective` includes the map and universe around it (INV-3).
 */
export function PartAudience({
  audience,
  effective,
  names,
  players,
  legend,
  pending,
  onReveal,
}: {
  audience: Audience
  effective: Audience
  names: Map<string, string>
  players: User[]
  legend: string
  pending: boolean
  onReveal: (audience: Audience) => void
}) {
  const { t } = useTranslation('mapSettings')
  return (
    <div className="flex flex-wrap items-center justify-between gap-2">
      {effective.kind === 'allPlayers' ? (
        <span className="inline-flex items-center gap-2 text-xs text-muted">
          <UsersRound className="size-3.5" aria-hidden />
          {t('visibleToAll')}
        </span>
      ) : (
        <SealLabel audience={audience} effective={effective} names={names} />
      )}
      <RevealActions
        audience={audience}
        effective={effective}
        players={players}
        pending={pending}
        legend={legend}
        onReveal={onReveal}
        size="xs"
      />
    </div>
  )
}

/**
 * Up and down within a list. At either end the button stays focusable (so focus never drops to
 * the page after a move) but does nothing and says so.
 */
export function MoveButtons({
  name,
  canUp,
  canDown,
  onMove,
}: {
  name: string
  canUp: boolean
  canDown: boolean
  onMove: (step: -1 | 1) => void
}) {
  const { t } = useTranslation('mapSettings')
  const buttons: [-1 | 1, boolean, string, typeof ArrowUp][] = [
    [-1, canUp, t('moveUp', { name }), ArrowUp],
    [1, canDown, t('moveDown', { name }), ArrowDown],
  ]
  return (
    <div className="flex shrink-0 gap-0.5">
      {buttons.map(([step, can, label, Icon]) => (
        <Button
          key={step}
          variant="ghost"
          size="icon"
          className="size-8 aria-disabled:cursor-not-allowed aria-disabled:opacity-40"
          aria-label={label}
          title={label}
          aria-disabled={can ? undefined : true}
          onClick={() => {
            if (can) onMove(step)
          }}
        >
          <Icon aria-hidden />
        </Button>
      ))}
    </div>
  )
}

/**
 * A name edited in place: saved when the field is left or Enter is pressed; Escape brings the
 * saved name back. A blank name is never sent.
 */
export function NameField({
  label,
  accessibleName,
  value,
  onSave,
  error,
}: {
  label: string
  accessibleName: string
  value: string
  onSave: (name: string) => void
  error?: string | undefined
}) {
  const { t } = useTranslation('mapSettings')
  const [text, setText] = useState(value)
  const [seen, setSeen] = useState(value)
  const [blank, setBlank] = useState(false)
  // A new name from the server (this field's own save, or a reload) replaces what's shown.
  if (seen !== value) {
    setSeen(value)
    setText(value)
  }
  const commit = () => {
    if (!text.trim()) {
      setBlank(true)
      return
    }
    setBlank(false)
    if (text !== value) onSave(text)
  }
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Enter') {
      event.preventDefault()
      commit()
    } else if (event.key === 'Escape') {
      setText(value)
      setBlank(false)
    }
  }
  return (
    <Field label={label} error={blank ? t('nameRequired') : error}>
      <Input
        className="h-9"
        aria-label={accessibleName}
        value={text}
        maxLength={100}
        onChange={(event) => setText(event.target.value)}
        onBlur={commit}
        onKeyDown={onKeyDown}
      />
    </Field>
  )
}

/** A pin colour as a dot (decorative; the name is said elsewhere). */
export function ColorDot({ color, className }: { color: PinColor; className?: string }) {
  return (
    <span aria-hidden className={cn(pinColorClass(color), 'block rounded-full bg-[var(--pin)]', className)} />
  )
}

/** A group's look: its icon on its colour, as pins wear it. */
export function GroupBadge({ color, icon }: { color: PinColor; icon: PinIcon }) {
  const Icon = PIN_ICONS[icon]
  return (
    <span
      aria-hidden
      className={cn(
        pinColorClass(color),
        'grid size-8 shrink-0 place-items-center rounded-full bg-[var(--pin)] text-white ring-2 ring-white',
      )}
    >
      <Icon className="size-4" />
    </span>
  )
}

const choiceRing =
  'has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-verdigris has-focus-visible:outline-solid'

/** The pin colours as radio buttons, each named (maps:colors.*), the chosen one ringed and ticked. */
export function ColorChoice({
  legend,
  srLegend,
  value,
  onChange,
}: {
  legend: string
  /** What screen readers hear instead, when the panel shows several (e.g. "Colour of Towns"). */
  srLegend?: string
  value: PinColor
  onChange: (color: PinColor) => void
}) {
  const { t } = useTranslation('maps')
  const name = useId()
  return (
    <fieldset className="flex flex-col gap-1.5">
      <legend className="mb-1 text-sm font-medium">
        {srLegend ? (
          <>
            <span aria-hidden>{legend}</span>
            <span className="sr-only">{srLegend}</span>
          </>
        ) : (
          legend
        )}
      </legend>
      <div className="flex flex-wrap gap-1">
        {PIN_COLORS.map((color) => {
          const label = t(`colors.${color}`)
          const checked = color === value
          return (
            <label
              key={color}
              title={label}
              className={cn(
                'relative grid size-9 cursor-pointer place-items-center rounded-full border-2',
                checked ? 'border-ink' : 'border-transparent hover:border-line-strong',
                choiceRing,
              )}
            >
              <input
                type="radio"
                name={name}
                className="sr-only"
                checked={checked}
                onChange={() => onChange(color)}
              />
              <ColorDot color={color} className="size-6" />
              {checked ? <Check className="absolute size-3.5 text-white" aria-hidden /> : null}
              <span className="sr-only">{label}</span>
            </label>
          )
        })}
      </div>
    </fieldset>
  )
}

/**
 * The pin icons as radio buttons in a popover (38 would crowd a panel). The trigger shows the
 * chosen icon and its name (maps:icons.*).
 */
export function IconChoice({
  label,
  srLabel,
  value,
  onChange,
}: {
  label: string
  /** What screen readers hear instead, when the panel shows several (e.g. "Icon of Towns"). */
  srLabel?: string
  value: PinIcon
  onChange: (icon: PinIcon) => void
}) {
  const { t } = useTranslation('maps')
  const name = useId()
  const Chosen = PIN_ICONS[value]
  const chosenName = t(`icons.${value}`)
  return (
    <div className="flex flex-col gap-1.5">
      <span className="text-sm font-medium" aria-hidden>
        {label}
      </span>
      <Popover.Root>
        <Popover.Trigger asChild>
          <Button
            variant="secondary"
            size="sm"
            className="self-start"
            aria-label={`${srLabel ?? label}: ${chosenName}`}
          >
            <Chosen aria-hidden />
            {chosenName}
          </Button>
        </Popover.Trigger>
        <Popover.Portal>
          <Popover.Content
            align="start"
            sideOffset={6}
            className="z-50 w-[min(20rem,calc(100vw-2rem))] rounded-md border border-line bg-surface p-3 text-ink shadow-popover data-[state=open]:animate-fade-in"
          >
            <fieldset>
              <legend className="mb-2 text-sm font-medium">{srLabel ?? label}</legend>
              <div className="grid grid-cols-6 gap-1">
                {PIN_ICON_KEYS.map((key) => {
                  const Glyph = PIN_ICONS[key]
                  const iconName = t(`icons.${key}`)
                  return (
                    <label
                      key={key}
                      title={iconName}
                      className={cn(
                        'grid size-10 cursor-pointer place-items-center rounded-sm border',
                        key === value ? 'border-ink bg-ink/10' : 'border-transparent hover:bg-ink/6',
                        choiceRing,
                      )}
                    >
                      <input
                        type="radio"
                        name={name}
                        className="sr-only"
                        checked={key === value}
                        onChange={() => onChange(key)}
                      />
                      <Glyph className="size-5" aria-hidden />
                      <span className="sr-only">{iconName}</span>
                    </label>
                  )
                })}
              </div>
            </fieldset>
          </Popover.Content>
        </Popover.Portal>
      </Popover.Root>
    </div>
  )
}
