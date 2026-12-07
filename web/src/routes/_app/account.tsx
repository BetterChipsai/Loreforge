import { useMutation, useQueryClient, useSuspenseQuery } from '@tanstack/react-query'
import { createFileRoute, useRouter } from '@tanstack/react-router'
import { type FormEvent, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { endSession, meQueryOptions } from '@/api/session'
import { passwordsMatch } from '@/lib/accountDraft'
import { AgentTokensSection } from '@/components/account/AgentTokensSection'
import { RecoveryKeySection } from '@/components/account/RecoveryKeySection'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { useErrorMessage } from '@/lib/errors'
import { useFocusOnError } from '@/lib/useFocusOnError'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

export const Route = createFileRoute('/_app/account')({
  component: AccountPage,
})

function Section({ id, title, children }: { id: string; title: string; children: React.ReactNode }) {
  return (
    <section aria-labelledby={id} className="border-t border-line pt-6">
      <h2 id={id} className="font-serif text-xl font-semibold">
        {title}
      </h2>
      <div className="mt-4">{children}</div>
    </section>
  )
}

function AccountPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('account.title'))
  const { data: me } = useSuspenseQuery(meQueryOptions)
  if (!me) return null

  return (
    <div className="flex max-w-xl flex-col gap-8">
      <header>
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('account.title')}</h1>
        <p className="mt-2 text-muted">{t('account.signedInAs', { username: me.username })}</p>
      </header>
      <ProfileForm initialName={me.displayName} />
      <PasswordForm />
      {me.role === 'dm' ? (
        <RecoveryKeySection id="recovery-key" title={t('account.recoveryKey.title')} />
      ) : null}
      <SessionsSection />
      <AgentTokensSection id="agents" title={t('account.agents.title')} isDm={me.role === 'dm'} />
    </div>
  )
}

function ProfileForm({ initialName }: { initialName: string }) {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const [displayName, setDisplayName] = useState(initialName)
  // Follow renames made elsewhere (e.g. by a DM on the players page), deriving during render.
  const [shownName, setShownName] = useState(initialName)
  if (initialName !== shownName) {
    setShownName(initialName)
    setDisplayName(initialName)
  }

  const save = useMutation({
    mutationFn: () => unwrap(fetchClient.PATCH('/api/v1/account', { body: { displayName } })),
    onSuccess: (me) => {
      queryClient.setQueryData(meQueryOptions.queryKey, me)
      setDisplayName(me.displayName)
    },
  })
  const error = save.error ? toMessage(save.error) : undefined
  const formRef = useFocusOnError(save.error)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    save.mutate()
  }

  return (
    <Section id="profile" title={t('account.profile.title')}>
      <form ref={formRef} onSubmit={submit} className="flex flex-col gap-4" noValidate>
        {error && !error.field ? <Alert tone="error">{error.message}</Alert> : null}
        {save.isSuccess ? <Alert tone="success">{t('account.profile.saved')}</Alert> : null}
        <Field
          label={t('auth.displayName')}
          hint={t('auth.displayNameHint')}
          error={error?.field === 'displayName' ? error.message : undefined}
        >
          <Input
            name="displayName"
            required
            value={displayName}
            onChange={(event) => setDisplayName(event.target.value)}
          />
        </Field>
        <div>
          <Button type="submit" variant="primary" disabled={save.isPending}>
            {t('common.save')}
          </Button>
        </div>
      </form>
    </Section>
  )
}

function PasswordForm() {
  const { t } = useTranslation()
  const toMessage = useErrorMessage()
  const [current, setCurrent] = useState('')
  const [next, setNext] = useState('')
  const [confirm, setConfirm] = useState('')
  const [mismatch, setMismatch] = useState<object | null>(null)

  const change = useMutation({
    mutationFn: () =>
      unwrap(
        fetchClient.POST('/api/v1/account/password', {
          body: { currentPassword: current, newPassword: next },
        }),
      ),
    onSuccess: () => {
      setCurrent('')
      setNext('')
      setConfirm('')
    },
  })
  const error = change.error ? toMessage(change.error) : undefined
  const fieldError = (field: string) => (error?.field === field ? error.message : undefined)
  const formRef = useFocusOnError(mismatch ?? change.error)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    const matches = passwordsMatch({ password: next, confirm })
    setMismatch(matches ? null : {})
    if (matches) change.mutate()
  }

  return (
    <Section id="password" title={t('account.password.title')}>
      <form ref={formRef} onSubmit={submit} className="flex flex-col gap-4" noValidate>
        {error && !error.field ? <Alert tone="error">{error.message}</Alert> : null}
        {change.isSuccess ? <Alert tone="success">{t('account.password.saved')}</Alert> : null}
        <Field label={t('account.password.current')} error={fieldError('currentPassword')}>
          <Input
            name="currentPassword"
            type="password"
            autoComplete="current-password"
            required
            value={current}
            onChange={(event) => setCurrent(event.target.value)}
          />
        </Field>
        <Field
          label={t('account.password.new')}
          hint={t('auth.passwordHint')}
          error={fieldError('newPassword')}
        >
          <Input
            name="newPassword"
            type="password"
            autoComplete="new-password"
            required
            value={next}
            onChange={(event) => setNext(event.target.value)}
          />
        </Field>
        <Field label={t('auth.confirmPassword')} error={mismatch ? t('auth.passwordMismatch') : undefined}>
          <Input
            name="confirmPassword"
            type="password"
            autoComplete="new-password"
            required
            value={confirm}
            onChange={(event) => setConfirm(event.target.value)}
          />
        </Field>
        <div>
          <Button type="submit" variant="primary" disabled={change.isPending}>
            {t('account.password.submit')}
          </Button>
        </div>
      </form>
    </Section>
  )
}

function SessionsSection() {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const router = useRouter()
  const toMessage = useErrorMessage()
  const [confirming, setConfirming] = useState(false)
  const opener = useRef<HTMLButtonElement>(null)

  const signOutEverywhere = useMutation({
    mutationFn: () => unwrap(fetchClient.POST('/api/v1/auth/logout-everywhere')),
    onSuccess: () => {
      endSession(queryClient)
      void router.navigate({ to: '/login' })
    },
  })

  return (
    <Section id="sessions" title={t('account.sessions.title')}>
      <p className="max-w-[68ch] text-sm text-muted">{t('account.sessions.intro')}</p>
      <Button
        ref={opener}
        className="mt-4"
        onClick={() => {
          signOutEverywhere.reset()
          setConfirming(true)
        }}
      >
        {t('account.sessions.action')}
      </Button>
      <ConfirmDialog
        open={confirming}
        onOpenChange={setConfirming}
        title={t('account.sessions.confirmTitle')}
        description={t('account.sessions.confirmBody')}
        confirmLabel={t('account.sessions.action')}
        pending={signOutEverywhere.isPending}
        error={signOutEverywhere.error ? toMessage(signOutEverywhere.error).message : undefined}
        returnFocusTo={opener}
        onConfirm={() => signOutEverywhere.mutate()}
      />
    </Section>
  )
}
