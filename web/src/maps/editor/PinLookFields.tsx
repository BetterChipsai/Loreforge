import '@/maps/maps.css'

import { type ReactNode, useId } from 'react'
import { useTranslation } from 'react-i18next'

import type { PinColor, PinGroupView, PinIcon } from '@/api/maps'
import { cn } from '@/lib/cn'
import { PIN_COLORS, PIN_ICON_KEYS, PIN_ICONS, pinColorClass } from '@/maps/pinStyle'

/**
 * One choice of a tile grid: a transparent radio button over the whole tile (so the tile is the
 * touch target), drawn by the tile behind it. Native radios of one `name` give the grid arrow keys.
 */
export function Tile({
  name,
  checked,
  label,
  wide,
  onChoose,
  children,
}: {
  name: string
  checked: boolean
  label: string
  wide?: boolean
  onChoose: () => void
  children: ReactNode
}) {
  return (
    <label className={cn('relative flex', wide && 'col-span-2')} title={label}>
      <input
        type="radio"
        name={name}
        className="peer absolute inset-0 m-0 size-full cursor-pointer appearance-none opacity-0"
        checked={checked}
        onChange={onChoose}
      />
      <span
        className={cn(
          'flex h-9 w-full items-center justify-center gap-1.5 rounded-sm border text-xs peer-hover:bg-ink/6',
          'peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-verdigris',
          checked ? 'border-ink bg-ink/8' : 'border-line',
        )}
      >
        {children}
      </span>
      <span className="sr-only">{label}</span>
    </label>
  )
}

/**
 * A pin's icon and colour (SPEC §8): the Lucide subset and the fixed palette, or `null` for the
 * group's (or, without a group, the default). Each choice saves at once.
 */
export function PinLookFields({
  icon,
  color,
  group,
  disabled,
  onIcon,
  onColor,
}: {
  icon: PinIcon | null
  color: PinColor | null
  /** The pin's group, whose icon and colour `null` stands for. */
  group: PinGroupView | undefined
  disabled?: boolean
  onIcon: (icon: PinIcon | null) => void
  onColor: (color: PinColor | null) => void
}) {
  return (
    <>
      <PinIconField icon={icon} group={group} disabled={disabled} onIcon={onIcon} />
      <PinColorField color={color} group={group} disabled={disabled} onColor={onColor} />
    </>
  )
}

/** "Group’s" with a group, "Default" without: what `null` is called. */
function useInheritedLabel(group: PinGroupView | undefined): string {
  const { t } = useTranslation('mapEditor')
  return group ? t('pin.fromGroup') : t('pin.byDefault')
}

/** A pin's icon: one of the Lucide subset, or `null` for its group's (or the default). */
export function PinIconField({
  icon,
  group,
  disabled,
  onIcon,
}: {
  icon: PinIcon | null
  /** The group whose icon `null` stands for. */
  group: PinGroupView | undefined
  disabled?: boolean | undefined
  onIcon: (icon: PinIcon | null) => void
}) {
  const { t } = useTranslation('mapEditor')
  const { t: maps } = useTranslation('maps')
  const name = useId()
  const inherited = useInheritedLabel(group)
  const InheritedIcon = PIN_ICONS[group?.icon ?? 'mapPin']

  return (
    <fieldset disabled={disabled} className="flex flex-col gap-2">
      <legend className="mb-1 text-sm font-medium">{t('pin.icon')}</legend>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(2.25rem,1fr))] gap-1">
        <Tile
          name={name}
          checked={icon === null}
          label={`${inherited}: ${maps(`icons.${group?.icon ?? 'mapPin'}`)}`}
          wide
          onChoose={() => onIcon(null)}
        >
          <InheritedIcon className="size-4" aria-hidden />
          <span aria-hidden>{inherited}</span>
        </Tile>
        {PIN_ICON_KEYS.map((key) => {
          const Icon = PIN_ICONS[key]
          return (
            <Tile
              key={key}
              name={name}
              checked={icon === key}
              label={maps(`icons.${key}`)}
              onChoose={() => onIcon(key)}
            >
              <Icon className="size-4" aria-hidden />
            </Tile>
          )
        })}
      </div>
    </fieldset>
  )
}

/**
 * A colour from the fixed palette, or `null` for the group's (or the default): a pin's, and an
 * area's fill and outline.
 */
export function PinColorField({
  color,
  group,
  disabled,
  onColor,
}: {
  color: PinColor | null
  /** The group whose colour `null` stands for. */
  group: PinGroupView | undefined
  disabled?: boolean | undefined
  onColor: (color: PinColor | null) => void
}) {
  const { t } = useTranslation('mapEditor')
  const { t: maps } = useTranslation('maps')
  const name = useId()
  const inherited = useInheritedLabel(group)
  const inheritedColor = group?.color ?? 'ink'

  return (
    <fieldset disabled={disabled} className="flex flex-col gap-2">
      <legend className="mb-1 text-sm font-medium">{t('pin.color')}</legend>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(2.25rem,1fr))] gap-1">
        <Tile
          name={name}
          checked={color === null}
          label={`${inherited}: ${maps(`colors.${inheritedColor}`)}`}
          wide
          onChoose={() => onColor(null)}
        >
          <Swatch color={inheritedColor} />
          <span aria-hidden>{inherited}</span>
        </Tile>
        {PIN_COLORS.map((key) => (
          <Tile
            key={key}
            name={name}
            checked={color === key}
            label={maps(`colors.${key}`)}
            onChoose={() => onColor(key)}
          >
            <Swatch color={key} />
          </Tile>
        ))}
      </div>
    </fieldset>
  )
}

/** A colour sample: the pin palette's own class sets `--pin` for both themes (maps.css). */
function Swatch({ color }: { color: PinColor }) {
  return (
    <span
      aria-hidden
      className={cn('size-4 rounded-full bg-(--pin) ring-1 ring-ink/30', pinColorClass(color))}
    />
  )
}
