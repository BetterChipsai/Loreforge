import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { createFileRoute, Link, useRouter } from '@tanstack/react-router'
import { type FormEvent, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { startSession, useFragmentToken } from '@/api/session'
import { passwordsMatch } from '@/lib/accountDraft'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { useErrorMessage } from '@/lib/errors'
import { useFocusOnError } from '@/lib/useFocusOnError'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

export const Route = createFileRoute('/_auth/reset-password')({
  component: ResetPasswordPage,
})

function ResetPasswordPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('auth.reset.title'))
  const token = useFragmentToken()
  const router = useRouter()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const [password, setPassword] = useState('')
  const [confirm, setConfirm] = useState('')
  const [mismatch, setMismatch] = useState<object | null>(null)
  const [completed, setCompleted] = useState(false)

  const reset = useQuery({
    queryKey: ['reset-inspect', token],
    queryFn: () =>
      unwrap(fetchClient.POST('/api/v1/auth/password-reset/inspect', { body: { token: token ?? '' } })),
    // Once the reset succeeded the token is spent; never re-check it (e.g. after the cache is cleared).
    enabled: Boolean(token) && !completed,
    retry: false,
    staleTime: Infinity,
  })

  const complete = useMutation({
    mutationFn: () =>
      unwrap(fetchClient.POST('/api/v1/auth/password-reset', { body: { token: token ?? '', password } })),
    onSuccess: (me) => {
      setCompleted(true)
      startSession(queryClient, me)
      void router.navigate({ to: '/' })
    },
  })
  const error = complete.error ? toMessage(complete.error) : undefined
  const formRef = useFocusOnError(mismatch ?? complete.error)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    const matches = passwordsMatch({ password, confirm })
    setMismatch(matches ? null : {})
    if (matches) complete.mutate()
  }

  const signInLink = (
    <Link to="/login" className="text-sm text-verdigris underline underline-offset-4">
      {t('auth.signInInstead')}
    </Link>
  )

  return (
    <>
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('auth.reset.title')}</h1>
      {!token ? (
        <div className="mt-6 flex flex-col gap-4">
          <Alert>{t('auth.reset.missingToken')}</Alert>
          {signInLink}
        </div>
      ) : reset.isPending ? (
        <p role="status" className="mt-6 text-muted">
          {t('auth.reset.checking')}
        </p>
      ) : reset.isError ? (
        <div className="mt-6 flex flex-col gap-4">
          <Alert tone="error">{toMessage(reset.error).message}</Alert>
          {signInLink}
        </div>
      ) : (
        <>
          <p className="mt-2 text-muted">{t('auth.reset.intro', { username: reset.data.username })}</p>
          <form ref={formRef} onSubmit={submit} className="mt-6 flex flex-col gap-4" noValidate>
            {error && error.field !== 'password' ? <Alert tone="error">{error.message}</Alert> : null}
            <Field
              label={t('auth.password')}
              hint={t('auth.passwordHint')}
              error={error?.field === 'password' ? error.message : undefined}
            >
              <Input
                name="password"
                type="password"
                autoComplete="new-password"
                required
                value={password}
                onChange={(event) => setPassword(event.target.value)}
              />
            </Field>
            <Field
              label={t('auth.confirmPassword')}
              error={mismatch ? t('auth.passwordMismatch') : undefined}
            >
              <Input
                name="confirm"
                type="password"
                autoComplete="new-password"
                required
                value={confirm}
                onChange={(event) => setConfirm(event.target.value)}
              />
            </Field>
            <Button type="submit" variant="primary" disabled={complete.isPending}>
              {t('auth.reset.submit')}
            </Button>
          </form>
        </>
      )}
    </>
  )
}
