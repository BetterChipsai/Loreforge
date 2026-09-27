import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { createFileRoute, redirect } from '@tanstack/react-router'
import { MoreHorizontal } from 'lucide-react'
import { type FormEvent, type RefObject, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import type { components } from '@/api/schema.gen'
import { meQueryOptions } from '@/api/session'
import { Alert } from '@/components/ui/alert'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { CopyField } from '@/components/ui/copy-field'
import { ConfirmDialog, Dialog, DialogContent } from '@/components/ui/dialog'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { useErrorMessage } from '@/lib/errors'
import { useFocusOnError } from '@/lib/useFocusOnError'
import { useDateTime } from '@/lib/format'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

type User = components['schemas']['UserAdminView']

export const Route = createFileRoute('/_app/admin/players')({
  // A convenience only: the server rejects players on every account-management endpoint.
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: PlayersPage,
})

const usersQuery = {
  queryKey: ['users'],
  queryFn: () => unwrap(fetchClient.GET('/api/v1/users')),
}

const invitesQuery = {
  queryKey: ['invites'],
  queryFn: () => unwrap(fetchClient.GET('/api/v1/invites')),
}

function PlayersPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('admin.players.title'))
  return (
    <div className="flex max-w-3xl flex-col gap-10">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('admin.players.title')}</h1>
      <InviteSection />
      <AccountsSection />
    </div>
  )
}

function InviteSection() {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const formatDate = useDateTime()
  const [preset, setPreset] = useState('')
  const invites = useQuery(invitesQuery)

  const create = useMutation({
    mutationFn: () =>
      unwrap(
        fetchClient.POST('/api/v1/invites', {
          body: { presetDisplayName: preset.trim() ? preset : null },
        }),
      ),
    onSuccess: () => {
      setPreset('')
      void queryClient.invalidateQueries({ queryKey: invitesQuery.queryKey })
    },
  })
  const revoke = useMutation({
    mutationFn: (id: string) =>
      unwrap(fetchClient.DELETE('/api/v1/invites/{id}', { params: { path: { id } } })),
    onSuccess: () => openHeading.current?.focus(),
    onSettled: () => void queryClient.invalidateQueries({ queryKey: invitesQuery.queryKey }),
  })
  const createError = create.error ? toMessage(create.error) : undefined
  const formRef = useFocusOnError(create.error)
  // Revoking removes the focused button; focus moves to the list heading instead.
  const openHeading = useRef<HTMLHeadingElement>(null)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    create.mutate()
  }

  return (
    <section aria-labelledby="invite-title" className="flex flex-col gap-4">
      <h2 id="invite-title" className="font-serif text-xl font-semibold">
        {t('admin.players.invite.title')}
      </h2>
      <p className="max-w-[68ch] text-muted">{t('admin.players.invite.intro')}</p>
      <form ref={formRef} onSubmit={submit} className="flex max-w-md flex-col gap-4" noValidate>
        {createError && !createError.field ? <Alert tone="error">{createError.message}</Alert> : null}
        <Field
          label={t('admin.players.invite.preset')}
          hint={t('admin.players.invite.presetHint')}
          error={createError?.field ? createError.message : undefined}
        >
          <Input
            name="presetDisplayName"
            value={preset}
            onChange={(event) => setPreset(event.target.value)}
          />
        </Field>
        <div>
          <Button type="submit" variant="primary" disabled={create.isPending}>
            {t('admin.players.invite.submit')}
          </Button>
        </div>
      </form>
      {create.data ? (
        <div className="flex max-w-xl flex-col gap-3">
          <Alert tone="success">{t('admin.players.invite.created')}</Alert>
          <CopyField label={t('admin.players.invite.link')} value={create.data.url} />
        </div>
      ) : null}

      <h3 ref={openHeading} tabIndex={-1} className="mt-4 text-sm font-medium text-muted focus:outline-none">
        {t('admin.players.open.title')}
      </h3>
      {revoke.error ? <Alert tone="error">{toMessage(revoke.error).message}</Alert> : null}
      {invites.isError ? <Alert tone="error">{toMessage(invites.error).message}</Alert> : null}
      {invites.data?.length === 0 ? (
        <p className="text-sm text-muted">{t('admin.players.open.empty')}</p>
      ) : null}
      {invites.data && invites.data.length > 0 ? (
        <ul className="divide-y divide-line border-y border-line">
          {invites.data.map((invite) => (
            <li key={invite.id} className="flex flex-wrap items-center justify-between gap-2 py-3">
              <div className="min-w-0">
                <p className="text-sm font-medium">
                  {invite.presetDisplayName
                    ? t('admin.players.open.for', { name: invite.presetDisplayName })
                    : t('admin.players.open.anyone')}
                </p>
                <p className="text-sm text-muted">
                  {t('admin.players.open.expires', { date: formatDate(invite.expiresAt) })}
                </p>
              </div>
              <Button
                variant="secondary"
                size="sm"
                aria-label={t('admin.players.open.revokeLabel', { date: formatDate(invite.createdAt) })}
                disabled={revoke.isPending}
                onClick={() => revoke.mutate(invite.id)}
              >
                {t('admin.players.open.revoke')}
              </Button>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  )
}

type Pending =
  | { kind: 'rename'; user: User }
  | { kind: 'deactivate'; user: User }
  | { kind: 'demote'; user: User }
  | { kind: 'promote'; user: User }
  | { kind: 'reset'; user: User; url: string }
  | null

type Verb = 'deactivate' | 'reactivate' | 'promote' | 'demote'

function AccountsSection() {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const formatDate = useDateTime()
  const users = useQuery(usersQuery)
  const me = useQuery(meQueryOptions).data
  const [pending, setPending] = useState<Pending>(null)
  // Only the most recent failure is shown: inside the open dialog, or above the list.
  const [failure, setFailure] = useState<unknown>(null)
  // Dialogs open from a row's menu; closing one returns focus to that menu's button.
  const menuButtons = useRef(new Map<string, HTMLButtonElement>())
  const returnFocus = useRef<HTMLElement | null>(null)

  const open = (next: NonNullable<Pending>) => {
    returnFocus.current = menuButtons.current.get(next.user.id) ?? null
    setFailure(null)
    setPending(next)
  }
  const close = () => setPending(null)

  const refresh = () => void queryClient.invalidateQueries({ queryKey: usersQuery.queryKey })
  const action = useMutation({
    mutationFn: ({ user, verb }: { user: User; verb: Verb }) => {
      const params = { params: { path: { id: user.id } } }
      switch (verb) {
        case 'deactivate':
          return unwrap(fetchClient.POST('/api/v1/users/{id}/deactivate', params))
        case 'reactivate':
          return unwrap(fetchClient.POST('/api/v1/users/{id}/reactivate', params))
        case 'promote':
          return unwrap(fetchClient.POST('/api/v1/users/{id}/promote', params))
        case 'demote':
          return unwrap(fetchClient.POST('/api/v1/users/{id}/demote', params))
      }
    },
    onMutate: () => setFailure(null),
    onError: (error) => setFailure(error),
    onSuccess: close,
    onSettled: refresh,
  })
  const resetLink = useMutation({
    mutationFn: (user: User) =>
      unwrap(
        fetchClient.POST('/api/v1/users/{id}/password-reset', { params: { path: { id: user.id } } }),
      ).then((link) => ({ user, url: link.url })),
    onMutate: () => setFailure(null),
    onError: (error) => setFailure(error),
    onSuccess: ({ user, url }) => open({ kind: 'reset', user, url }),
  })
  const onRenamed = (renamed: User) => {
    refresh()
    // Renaming yourself changes the name in the header and on the account page too.
    if (renamed.id === me?.id) void queryClient.invalidateQueries({ queryKey: meQueryOptions.queryKey })
  }

  const failureMessage = failure ? toMessage(failure).message : undefined
  const confirming =
    pending?.kind === 'deactivate' || pending?.kind === 'demote' || pending?.kind === 'promote'
  const activeDms = users.data?.filter((user) => user.role === 'dm' && user.active).length ?? 0
  const confirmProps = (kind: 'deactivate' | 'demote' | 'promote') => ({
    open: pending?.kind === kind,
    onOpenChange: (isOpen: boolean) => {
      if (!isOpen) close()
    },
    pending: action.isPending,
    error: pending?.kind === kind ? failureMessage : undefined,
    onConfirm: () => {
      if (pending) action.mutate({ user: pending.user, verb: kind })
    },
  })
  const name = pending?.user.displayName ?? ''

  return (
    <section aria-labelledby="accounts-title" className="flex flex-col gap-4">
      <h2 id="accounts-title" className="font-serif text-xl font-semibold">
        {t('admin.players.accounts.title')}
      </h2>
      {failureMessage && !confirming ? <Alert tone="error">{failureMessage}</Alert> : null}
      {users.isError ? <Alert tone="error">{toMessage(users.error).message}</Alert> : null}
      {users.data ? (
        <ul className="divide-y divide-line border-y border-line">
          {users.data.map((user) => {
            // The server refuses to remove the last active DM, so don't offer it.
            const lastDm = user.role === 'dm' && user.active && activeDms <= 1
            return (
              <li key={user.id} className="flex flex-wrap items-center justify-between gap-3 py-3">
                <div className="min-w-0">
                  <p className="flex flex-wrap items-center gap-2 font-medium">
                    <span className="truncate">{user.displayName}</span>
                    {user.id === me?.id ? (
                      <span className="text-sm font-normal text-muted">
                        ({t('admin.players.accounts.you')})
                      </span>
                    ) : null}
                    <Badge tone={user.role === 'dm' ? 'strong' : 'neutral'}>
                      {t(`user.role.${user.role}`)}
                    </Badge>
                    {!user.active ? (
                      <Badge tone="muted">{t('admin.players.accounts.deactivated')}</Badge>
                    ) : null}
                  </p>
                  <p className="text-sm text-muted">
                    <span className="font-mono">{user.username}</span> ·{' '}
                    {user.lastSeenAt
                      ? t('admin.players.accounts.lastSeen', { date: formatDate(user.lastSeenAt) })
                      : t('admin.players.accounts.neverSeen')}
                  </p>
                </div>
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button
                      ref={(node) => {
                        if (node) menuButtons.current.set(user.id, node)
                        else menuButtons.current.delete(user.id)
                      }}
                      variant="ghost"
                      size="icon"
                      aria-label={t('admin.players.accounts.actions', { name: user.displayName })}
                    >
                      <MoreHorizontal aria-hidden />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent>
                    <DropdownMenuItem onSelect={() => open({ kind: 'rename', user })}>
                      {t('admin.players.accounts.rename')}
                    </DropdownMenuItem>
                    {user.active ? (
                      <DropdownMenuItem onSelect={() => resetLink.mutate(user)}>
                        {t('admin.players.accounts.resetLink')}
                      </DropdownMenuItem>
                    ) : null}
                    {lastDm ? null : <DropdownMenuSeparator />}
                    {user.role === 'player' ? (
                      <DropdownMenuItem onSelect={() => open({ kind: 'promote', user })}>
                        {t('admin.players.accounts.promote')}
                      </DropdownMenuItem>
                    ) : null}
                    {user.role === 'dm' && !lastDm ? (
                      <DropdownMenuItem onSelect={() => open({ kind: 'demote', user })}>
                        {t('admin.players.accounts.demote')}
                      </DropdownMenuItem>
                    ) : null}
                    {user.active && !lastDm ? (
                      <DropdownMenuItem onSelect={() => open({ kind: 'deactivate', user })}>
                        {t('admin.players.accounts.deactivate')}
                      </DropdownMenuItem>
                    ) : null}
                    {!user.active ? (
                      <DropdownMenuItem onSelect={() => action.mutate({ user, verb: 'reactivate' })}>
                        {t('admin.players.accounts.reactivate')}
                      </DropdownMenuItem>
                    ) : null}
                  </DropdownMenuContent>
                </DropdownMenu>
              </li>
            )
          })}
        </ul>
      ) : null}

      {pending?.kind === 'rename' ? (
        <RenameDialog user={pending.user} onDone={close} onSaved={onRenamed} returnFocusTo={returnFocus} />
      ) : null}
      <ConfirmDialog
        {...confirmProps('promote')}
        returnFocusTo={returnFocus}
        title={t('admin.players.promote.title', { name })}
        description={t('admin.players.promote.body', { name })}
        confirmLabel={t('admin.players.promote.confirm')}
      />
      <ConfirmDialog
        {...confirmProps('demote')}
        returnFocusTo={returnFocus}
        title={t('admin.players.demote.title', { name })}
        description={t('admin.players.demote.body', { name })}
        confirmLabel={t('admin.players.demote.confirm')}
      />
      <ConfirmDialog
        {...confirmProps('deactivate')}
        returnFocusTo={returnFocus}
        title={t('admin.players.deactivate.title', { name })}
        description={t('admin.players.deactivate.body', { name })}
        confirmLabel={t('admin.players.deactivate.confirm')}
      />
      <Dialog
        open={pending?.kind === 'reset'}
        onOpenChange={(isOpen) => {
          if (!isOpen) close()
        }}
      >
        {pending?.kind === 'reset' ? (
          <DialogContent
            title={t('admin.players.reset.title', { name: pending.user.displayName })}
            description={t('admin.players.reset.body', { name: pending.user.displayName })}
            returnFocusTo={returnFocus}
          >
            <CopyField label={t('admin.players.reset.link')} value={pending.url} />
          </DialogContent>
        ) : null}
      </Dialog>
    </section>
  )
}

function RenameDialog({
  user,
  onDone,
  onSaved,
  returnFocusTo,
}: {
  user: User
  onDone: () => void
  onSaved: (user: User) => void
  returnFocusTo: RefObject<HTMLElement | null>
}) {
  const { t } = useTranslation()
  const toMessage = useErrorMessage()
  const [username, setUsername] = useState(user.username)
  const [displayName, setDisplayName] = useState(user.displayName)

  const save = useMutation({
    mutationFn: () =>
      unwrap(
        fetchClient.PATCH('/api/v1/users/{id}', {
          params: { path: { id: user.id } },
          body: { username, displayName },
        }),
      ),
    onSuccess: (saved) => {
      onSaved(saved)
      onDone()
    },
  })
  const error = save.error ? toMessage(save.error) : undefined
  const formRef = useFocusOnError(save.error)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    save.mutate()
  }

  return (
    <Dialog
      open
      onOpenChange={(isOpen) => {
        if (!isOpen) onDone()
      }}
    >
      <DialogContent
        title={t('admin.players.rename.title', { name: user.displayName })}
        returnFocusTo={returnFocusTo}
      >
        <form ref={formRef} onSubmit={submit} className="flex flex-col gap-4" noValidate>
          {error && !error.field ? <Alert tone="error">{error.message}</Alert> : null}
          <Field
            label={t('auth.username')}
            hint={t('auth.usernameHint')}
            error={error?.field === 'username' ? error.message : undefined}
          >
            <Input
              name="username"
              autoCapitalize="none"
              spellCheck={false}
              value={username}
              onChange={(event) => setUsername(event.target.value)}
            />
          </Field>
          <Field
            label={t('auth.displayName')}
            error={error?.field === 'displayName' ? error.message : undefined}
          >
            <Input
              name="displayName"
              value={displayName}
              onChange={(event) => setDisplayName(event.target.value)}
            />
          </Field>
          <div className="flex justify-end">
            <Button type="submit" variant="primary" disabled={save.isPending}>
              {t('common.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  )
}
