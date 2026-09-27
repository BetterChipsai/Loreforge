import { useQuery } from '@tanstack/react-query'
import { Eye, EyeOff } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { meQueryOptions } from '@/api/session'
import { usePlayers } from '@/api/users'
import { setViewAs, useViewAsId } from '@/api/viewer'
import { Button } from '@/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'

/** "View as player" (SPEC §4): DMs switch to any active player's exact view. */
export function ViewAsSwitcher() {
  const { t } = useTranslation()
  const { data: me } = useQuery(meQueryOptions)
  const isDm = me?.role === 'dm'
  const { players } = usePlayers(isDm)
  const viewAs = useViewAsId()
  if (!isDm) return null
  const active = players.filter((player) => player.active)

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="sm" aria-label={t('viewAs.menu')}>
          <Eye aria-hidden />
          <span className="hidden lg:inline">{t('viewAs.button')}</span>
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent>
        <DropdownMenuLabel>{t('viewAs.title')}</DropdownMenuLabel>
        {active.length === 0 ? (
          <DropdownMenuItem disabled>{t('viewAs.noPlayers')}</DropdownMenuItem>
        ) : (
          active.map((player) => (
            <DropdownMenuItem key={player.id} onSelect={() => setViewAs(player.id)}>
              {player.displayName}
              {viewAs === player.id ? <span className="sr-only">{t('viewAs.current')}</span> : null}
            </DropdownMenuItem>
          ))
        )}
        {viewAs ? (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem onSelect={() => setViewAs(null)}>
              <EyeOff aria-hidden />
              {t('viewAs.stop')}
            </DropdownMenuItem>
          </>
        ) : null}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

/** A persistent notice while a DM is viewing as a player (SPEC §4). */
export function ViewAsBanner() {
  const { t } = useTranslation()
  const { data: me } = useQuery(meQueryOptions)
  const isDm = me?.role === 'dm'
  const { names } = usePlayers(isDm)
  const viewAs = useViewAsId()
  if (!isDm || !viewAs) return null
  const name = names.get(viewAs) ?? t('audience.unknownPlayer')

  return (
    <div
      role="region"
      aria-label={t('viewAs.bannerLabel')}
      className="sticky top-14 z-20 flex flex-wrap items-center justify-center gap-x-4 gap-y-1 border-b border-wax bg-wax-tint px-4 py-2 text-sm text-ink"
    >
      <span className="flex items-center gap-2">
        <Eye className="size-4 text-wax" aria-hidden />
        {t('viewAs.banner', { name })}
      </span>
      <Button variant="secondary" size="sm" onClick={() => setViewAs(null)}>
        {t('viewAs.stopShort')}
      </Button>
    </div>
  )
}
