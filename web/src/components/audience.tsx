import { Lock } from 'lucide-react'
import { useId } from 'react'
import { useTranslation } from 'react-i18next'

import type { Audience } from '@/api/content'
import type { User } from '@/api/users'
import { ALL_PLAYERS, DM_ONLY, playersAudience, sameAudience } from '@/lib/audience'
import { cn } from '@/lib/cn'
import { useAudienceText } from '@/lib/useAudienceText'

/**
 * The seal's label (docs/DESIGN.md): a lock and who can see the element. When a container narrows
 * the audience that was set, the effective audience is shown as well (INV-3).
 */
export function SealLabel({
  audience,
  effective,
  names,
  label,
  className,
}: {
  audience: Audience
  effective?: Audience | undefined
  names: Map<string, string>
  label?: string | null | undefined
  className?: string
}) {
  const { t } = useTranslation()
  const text = useAudienceText(names)
  const narrowed = effective && !sameAudience(audience, effective)
  return (
    <span
      className={cn(
        'inline-flex flex-wrap items-center gap-x-2 gap-y-1 text-xs font-medium text-wax',
        className,
      )}
    >
      <Lock className="size-3.5 shrink-0" aria-hidden />
      {label ? <span className="text-ink">{label}</span> : null}
      <span>{t('audience.visibleTo', { audience: text(audience) })}</span>
      {narrowed ? <span>{t('audience.effectively', { audience: text(effective) })}</span> : null}
    </span>
  )
}

type Mode = 'dm' | 'allPlayers' | 'players'

/**
 * Chooses an audience: DM only, all players, or specific players. Shows the effective audience
 * when a container (universe, page) narrows the choice.
 */
export function AudienceControl({
  legend,
  value,
  onChange,
  players,
  effective,
  disabled,
}: {
  legend: string
  value: Audience
  onChange: (audience: Audience) => void
  players: User[]
  effective?: Audience | undefined
  disabled?: boolean
}) {
  const { t } = useTranslation()
  const id = useId()
  const names = new Map(players.map((player) => [player.id, player.displayName]))
  const text = useAudienceText(names)
  const chosen = value.kind === 'players' ? new Set(value.players) : new Set<string>()
  const setMode = (mode: Mode) => {
    if (mode === 'dm') onChange(DM_ONLY)
    else if (mode === 'allPlayers') onChange(ALL_PLAYERS)
    else onChange(value.kind === 'players' ? value : { kind: 'players', players: [] })
  }
  const toggle = (playerId: string, on: boolean) => {
    const next = new Set(chosen)
    if (on) next.add(playerId)
    else next.delete(playerId)
    // Keep "specific players" selected while choosing, even with nobody ticked yet.
    onChange(next.size === 0 ? { kind: 'players', players: [] } : playersAudience(next))
  }
  const modes: [Mode, string][] = [
    ['dm', t('audience.dmOnly')],
    ['allPlayers', t('audience.allPlayers')],
    ['players', t('audience.specificPlayers')],
  ]
  const narrowed = effective && !sameAudience(value, effective)

  return (
    <fieldset className="flex flex-col gap-2" disabled={disabled}>
      <legend className="mb-1 text-sm font-medium">{legend}</legend>
      <div className="flex flex-wrap gap-x-4 gap-y-2">
        {modes.map(([mode, label]) => (
          <label key={mode} className="inline-flex items-center gap-2 text-sm">
            <input
              type="radio"
              name={`${id}-mode`}
              className="size-4 accent-[var(--verdigris)]"
              checked={value.kind === mode}
              onChange={() => setMode(mode)}
            />
            {label}
          </label>
        ))}
      </div>
      {value.kind === 'players' ? (
        players.length === 0 ? (
          <p className="text-sm text-muted">{t('audience.noPlayers')}</p>
        ) : (
          <ul className="flex flex-col gap-1.5 border-l border-line pl-3">
            {players.map((player) => (
              <li key={player.id}>
                <label className="inline-flex items-center gap-2 text-sm">
                  <input
                    type="checkbox"
                    className="size-4 accent-[var(--verdigris)]"
                    checked={chosen.has(player.id)}
                    onChange={(event) => toggle(player.id, event.target.checked)}
                  />
                  {player.active
                    ? player.displayName
                    : t('audience.deactivated', { name: player.displayName })}
                </label>
              </li>
            ))}
          </ul>
        )
      ) : null}
      {value.kind === 'players' && value.players.length === 0 ? (
        <p className="text-sm text-muted">{t('audience.nobodyYet')}</p>
      ) : null}
      {narrowed ? (
        <p className="flex items-center gap-1.5 text-sm text-wax">
          <Lock className="size-3.5" aria-hidden />
          {t('audience.narrowedTo', { audience: text(effective) })}
        </p>
      ) : null}
    </fieldset>
  )
}
