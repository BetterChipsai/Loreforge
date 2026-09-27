import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { createFileRoute, Link, useRouter } from '@tanstack/react-router'
import { type FormEvent, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { startSession, useFragmentToken } from '@/api/session'
import { AccountFields } from '@/components/AccountFields'
import { type AccountDraft, emptyDraft, passwordsMatch } from '@/lib/accountDraft'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { useErrorMessage } from '@/lib/errors'
import { useFocusOnError } from '@/lib/useFocusOnError'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

export const Route = createFileRoute('/_auth/invite')({
  component: InvitePage,
})

function InvitePage() {
  const { t } = useTranslation()
  useDocumentTitle(t('auth.invite.title'))
  const token = useFragmentToken()
  const toMessage = useErrorMessage()

  const invite = useQuery({
    queryKey: ['invite-inspect', token],
    queryFn: () => unwrap(fetchClient.POST('/api/v1/invites/inspect', { body: { token: token ?? '' } })),
    enabled: Boolean(token),
    retry: false,
    staleTime: Infinity,
  })

  const signInLink = (
    <Link to="/login" className="text-sm text-verdigris underline underline-offset-4">
      {t('auth.signInInstead')}
    </Link>
  )

  return (
    <>
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('auth.invite.title')}</h1>
      {!token ? (
        <div className="mt-6 flex flex-col gap-4">
          <Alert>{t('auth.invite.missingToken')}</Alert>
          {signInLink}
        </div>
      ) : invite.isPending ? (
        <p role="status" className="mt-6 text-muted">
          {t('auth.invite.checking')}
        </p>
      ) : invite.isError ? (
        <div className="mt-6 flex flex-col gap-4">
          <Alert tone="error">{toMessage(invite.error).message}</Alert>
          {signInLink}
        </div>
      ) : (
        <AcceptForm token={token} preset={invite.data.presetDisplayName ?? ''} />
      )}
    </>
  )
}

/** Mounted once the invite is known valid, starting from the display name the DM suggested. */
function AcceptForm({ token, preset }: { token: string; preset: string }) {
  const { t } = useTranslation()
  const router = useRouter()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const [draft, setDraft] = useState<AccountDraft>({ ...emptyDraft, displayName: preset })
  const [mismatch, setMismatch] = useState<object | null>(null)

  const accept = useMutation({
    mutationFn: () =>
      unwrap(
        fetchClient.POST('/api/v1/invites/accept', {
          body: {
            token,
            username: draft.username,
            displayName: draft.displayName,
            password: draft.password,
          },
        }),
      ),
    onSuccess: (me) => {
      startSession(queryClient, me)
      void router.navigate({ to: '/' })
    },
  })
  const error = accept.error ? toMessage(accept.error) : undefined
  const formRef = useFocusOnError(mismatch ?? accept.error)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    const matches = passwordsMatch(draft)
    setMismatch(matches ? null : {})
    if (matches) accept.mutate()
  }

  return (
    <>
      <p className="mt-2 text-muted">{t('auth.invite.intro')}</p>
      <form ref={formRef} onSubmit={submit} className="mt-6 flex flex-col gap-4" noValidate>
        {error && !error.field ? <Alert tone="error">{error.message}</Alert> : null}
        <AccountFields draft={draft} onChange={setDraft} error={error} mismatch={Boolean(mismatch)} />
        <Button type="submit" variant="primary" disabled={accept.isPending}>
          {t('auth.invite.submit')}
        </Button>
      </form>
    </>
  )
}
