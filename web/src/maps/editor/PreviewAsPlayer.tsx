import { useNavigate } from '@tanstack/react-router'
import { UsersRound } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { mapHref } from '@/api/maps'
import type { User } from '@/api/users'
import { setViewAs } from '@/api/viewer'
import { Button } from '@/components/ui/button'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'

import { useLeaveEditor } from './unsaved'

/**
 * "View as player" from the map editor (SPEC §8): opens this map in the viewer exactly as the
 * chosen player sees it, through the same view-as as the header's switcher (the banner then offers
 * the way back, and the viewer "Edit as DM"). Leaving the editor saves what waits first, or asks.
 */
export function PreviewAsPlayer({ mapId, players }: { mapId: string; players: User[] }) {
  const { t } = useTranslation('mapEditor')
  const { t: common } = useTranslation()
  const navigate = useNavigate()
  const leave = useLeaveEditor()
  const active = players.filter((player) => player.active)

  const preview = (playerId: string) =>
    leave(() => {
      setViewAs(playerId)
      // Already settled (or the DM chose to leave anyway): the guard has nothing left to ask.
      void navigate({ ...mapHref(mapId), ignoreBlocker: true })
    })

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="secondary" size="sm">
          <UsersRound aria-hidden />
          {t('preview.button')}
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent>
        <DropdownMenuLabel>{t('preview.title')}</DropdownMenuLabel>
        {active.length === 0 ? (
          <DropdownMenuItem disabled>{common('viewAs.noPlayers')}</DropdownMenuItem>
        ) : (
          active.map((player) => (
            <DropdownMenuItem key={player.id} onSelect={() => preview(player.id)}>
              {player.displayName}
            </DropdownMenuItem>
          ))
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
