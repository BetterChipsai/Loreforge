import { Lock, Users } from 'lucide-react'
import { Popover } from 'radix-ui'
import { useId } from 'react'
import { useTranslation } from 'react-i18next'

import type { Audience } from '@/api/content'
import type { User } from '@/api/users'
import { AudienceControl } from '@/components/audience'
import { Button } from '@/components/ui/button'
import { DM_ONLY, sameAudience } from '@/lib/audience'
import { useAudienceText } from '@/lib/useAudienceText'

/**
 * Who may see a section or field (SPEC §6: "every field and section has an audience control,
 * default: inherit"). Fields that default to DM-only offer no "inherit" (ADR-076).
 */
export function SlotAudience({
  label,
  value,
  onChange,
  players,
  names,
  effective,
  dmDefault = false,
  inheritLabel,
}: {
  /** What the control is for, e.g. "Who can see Appearance". */
  label: string
  value: Audience | undefined
  onChange: (audience: Audience | undefined) => void
  players: User[]
  names: Map<string, string>
  /** The effective audience (page ∩ section ∩ field), shown when narrower. */
  effective: Audience
  dmDefault?: boolean
  /** How "inherit" reads here, e.g. "Same as the page". */
  inheritLabel: string
}) {
  const { t } = useTranslation()
  const id = useId()
  const text = useAudienceText(names)
  const own = value ?? (dmDefault ? DM_ONLY : undefined)
  const summary = own ? text(own) : inheritLabel
  const narrowed = own ? !sameAudience(own, effective) : effective.kind !== 'allPlayers'
  // The button shows the effective audience when narrowed, so its name says it too (INV-3,
  // and the visible text stays part of the name).
  const name = narrowed
    ? `${label}: ${summary}. ${t('audience.effectively', { audience: text(effective) })}`
    : `${label}: ${summary}`
  return (
    <Popover.Root>
      <Popover.Trigger asChild>
        <Button variant="ghost" size="sm" className="h-7 text-xs" aria-label={name}>
          {own || narrowed ? <Lock className="text-wax" aria-hidden /> : <Users aria-hidden />}
          <span className="max-w-40 truncate">{narrowed ? text(effective) : summary}</span>
        </Button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content
          align="end"
          sideOffset={6}
          className="z-50 flex max-h-(--radix-popover-content-available-height) w-80 flex-col gap-3 overflow-y-auto rounded-md border border-line bg-surface p-4 text-ink shadow-popover data-[state=open]:animate-fade-in"
        >
          {dmDefault ? null : (
            <fieldset className="flex flex-col gap-1.5">
              <legend className="mb-1 text-sm font-medium">{label}</legend>
              <label className="inline-flex items-center gap-2 text-sm">
                <input
                  type="radio"
                  name={`${id}-mode`}
                  className="size-4 accent-[var(--verdigris)]"
                  checked={value === undefined}
                  onChange={() => onChange(undefined)}
                />
                {inheritLabel}
              </label>
              <label className="inline-flex items-center gap-2 text-sm">
                <input
                  type="radio"
                  name={`${id}-mode`}
                  className="size-4 accent-[var(--verdigris)]"
                  checked={value !== undefined}
                  // Narrowing starts from DM only; widening is an explicit choice (INV-6).
                  onChange={() => onChange(DM_ONLY)}
                />
                {t('sheet.chooseAudience')}
              </label>
            </fieldset>
          )}
          {own ? (
            <AudienceControl
              legend={dmDefault ? label : t('sheet.whoSees')}
              value={own}
              players={players}
              effective={effective}
              onChange={(audience) => onChange(audience)}
            />
          ) : (
            <p className="text-xs text-muted">{t('sheet.inheritHint')}</p>
          )}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  )
}
