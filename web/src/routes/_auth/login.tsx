import { useMutation, useQueryClient, useSuspenseQuery } from '@tanstack/react-query'
import { createFileRoute, Link, redirect, useRouter } from '@tanstack/react-router'
import { type FormEvent, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { meQueryOptions, setupStatusQueryOptions, startSession } from '@/api/session'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { useErrorMessage } from '@/lib/errors'
import { safeRedirect } from '@/lib/redirect'
import { useDocumentTitle } from '@/lib/useDocumentTitle'
import { z } from '@/lib/zod'

export const Route = createFileRoute('/_auth/login')({
  validateSearch: z.object({ redirect: z.string().optional() }),
  beforeLoad: async ({ context }) => {
    if (await context.queryClient.ensureQueryData(meQueryOptions)) throw redirect({ to: '/' })
  },
  loader: ({ context }) => context.queryClient.ensureQueryData(setupStatusQueryOptions),
  component: LoginPage,
})

function LoginPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('auth.login.title'))
  const { data: setup } = useSuspenseQuery(setupStatusQueryOptions)
  const search = Route.useSearch()
  const router = useRouter()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const [username, setUsername] = useState('')
  const [password, setPassword] = useState('')

  const login = useMutation({
    mutationFn: () => unwrap(fetchClient.POST('/api/v1/auth/login', { body: { username, password } })),
    onSuccess: (me) => {
      startSession(queryClient, me)
      void router.navigate({ href: safeRedirect(search.redirect) })
    },
  })
  const error = login.error ? toMessage(login.error) : undefined

  const submit = (event: FormEvent) => {
    event.preventDefault()
    login.mutate()
  }

  return (
    <>
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('auth.login.title')}</h1>
      <p className="mt-2 text-muted">{t('auth.login.intro')}</p>
      {setup.needsSetup ? <Alert className="mt-6">{t('auth.login.needsSetup')}</Alert> : null}
      <form onSubmit={submit} className="mt-6 flex flex-col gap-4" noValidate>
        {error ? <Alert tone="error">{error.message}</Alert> : null}
        <Field label={t('auth.username')}>
          <Input
            name="username"
            autoComplete="username"
            autoCapitalize="none"
            spellCheck={false}
            required
            value={username}
            onChange={(event) => setUsername(event.target.value)}
          />
        </Field>
        <Field label={t('auth.password')}>
          <Input
            name="password"
            type="password"
            autoComplete="current-password"
            required
            value={password}
            onChange={(event) => setPassword(event.target.value)}
          />
        </Field>
        <Button type="submit" variant="primary" disabled={login.isPending}>
          {t('auth.login.submit')}
        </Button>
      </form>
      <Link
        to="/forgot-password"
        className="mt-4 inline-block text-sm text-verdigris underline underline-offset-4"
      >
        {t('auth.login.forgot')}
      </Link>
    </>
  )
}
