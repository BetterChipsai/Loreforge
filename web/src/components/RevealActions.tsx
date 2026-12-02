import { Eye } from 'lucide-react'
import { Popover } from 'radix-ui'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import type { Audience } from '@/api/content'
import type { User } from '@/api/users'
import { AudienceControl } from '@/components/audience'
import { Button } from '@/components/ui/button'
import { ALL_PLAYERS } from '@/lib/audience'

/**
 * One-click reveals (SPEC §4): "Reveal to all players", and "Reveal to…" with a choice of players.
 * Used on secret blocks, sections, fields and relations; a reveal is an ordinary save (ADR-066).
 */
export function RevealActions({
  audience,
  effective,
  players,
  pending,
  onReveal,
  legend,
  size = 'sm',
}: {
  /** The audience set on the element (the starting point for "Reveal to…"). */
  audience: Audience
  effective: Audience | undefined
  players: User[]
  pending: boolean
  onReveal: (audience: Audience) => void
  /** What the audience choice is about (default: a secret block). */
  legend?: string
  size?: 'sm' | 'xs'
}) {
  const { t } = useTranslation()
  const [draft, setDraft] = useState<Audience>(audience)
  const buttonClass = size === 'xs' ? 'h-7 text-xs' : undefined
  return (
    <div className="flex flex-wrap gap-1">
      {audience.kind !== 'allPlayers' ? (
        <Button
          variant="ghost"
          size="sm"
          className={buttonClass}
          disabled={pending}
          onClick={() => onReveal(ALL_PLAYERS)}
        >
          <Eye aria-hidden />
          {t('reveal.toAll')}
        </Button>
      ) : null}
      <Popover.Root onOpenChange={(open) => open && setDraft(audience)}>
        <Popover.Trigger asChild>
          <Button variant="ghost" size="sm" className={buttonClass}>
            {t('reveal.to')}
          </Button>
        </Popover.Trigger>
        <Popover.Portal>
          <Popover.Content
            align="end"
            sideOffset={6}
            className="z-50 flex max-h-(--radix-popover-content-available-height) w-80 flex-col gap-3 overflow-y-auto rounded-md border border-line bg-surface p-4 text-ink shadow-popover data-[state=open]:animate-fade-in"
          >
            <AudienceControl
              legend={legend ?? t('editor.secret.whoSees')}
              value={draft}
              onChange={setDraft}
              players={players}
              effective={effective}
            />
            <Popover.Close asChild>
              <Button variant="primary" size="sm" disabled={pending} onClick={() => onReveal(draft)}>
                {t('reveal.apply')}
              </Button>
            </Popover.Close>
          </Popover.Content>
        </Popover.Portal>
      </Popover.Root>
    </div>
  )
}
