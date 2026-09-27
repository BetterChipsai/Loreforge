import { useMutation, useQueryClient, useSuspenseQuery } from '@tanstack/react-query'
import { Link, useRouter } from '@tanstack/react-router'
import { LogOut, Settings, UserRound } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { endSession, meQueryOptions } from '@/api/session'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent } from '@/components/ui/dialog'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'
import { useErrorMessage } from '@/lib/errors'

export function UserMenu() {
  const { t } = useTranslation()
  const { data: me } = useSuspenseQuery(meQueryOptions)
  const queryClient = useQueryClient()
  const router = useRouter()
  const toMessage = useErrorMessage()

  // Only a confirmed sign-out ends the session here: after a failed request the cookie (and the
  // server session) would still be valid, so the next person at a shared device would be signed in.
  const signOut = useMutation({
    mutationFn: () => unwrap(fetchClient.POST('/api/v1/auth/logout')),
    onSuccess: () => {
      endSession(queryClient)
      void router.navigate({ to: '/login' })
    },
  })

  if (!me) return null
  return (
    <>
      <Dialog
        open={signOut.isError}
        onOpenChange={(open) => {
          if (!open) signOut.reset()
        }}
      >
        <DialogContent title={t('user.signOutFailed.title')}>
          <Alert tone="error">{toMessage(signOut.error).message}</Alert>
          <div className="mt-4 flex justify-end">
            <Button variant="primary" onClick={() => signOut.mutate()} disabled={signOut.isPending}>
              {t('user.signOutFailed.retry')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="sm" aria-label={t('user.menu', { name: me.displayName })}>
            <UserRound aria-hidden />
            <span className="hidden max-w-40 truncate sm:inline">{me.displayName}</span>
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent>
          <DropdownMenuLabel>
            {me.displayName} · {t(`user.role.${me.role}`)}
          </DropdownMenuLabel>
          <DropdownMenuItem asChild>
            <Link to="/account">
              <Settings aria-hidden />
              {t('user.account')}
            </Link>
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={() => signOut.mutate()} disabled={signOut.isPending}>
            <LogOut aria-hidden />
            {t('user.signOut')}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </>
  )
}
