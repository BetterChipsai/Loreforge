import { useMutation, useQueryClient } from '@tanstack/react-query'
import { createFileRoute, Link, useRouter } from '@tanstack/react-router'
import { type FormEvent, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { type SignedInWithKey, startSession, useFragmentToken } from '@/api/session'
import { AccountFields } from '@/components/AccountFields'
import { RecoveryKeyNotice } from '@/components/RecoveryKeyNotice'
import { type AccountDraft, emptyDraft, passwordsMatch } from '@/lib/accountDraft'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { brand } from '@/lib/brand'
import { useErrorMessage } from '@/lib/errors'
import { useFocusOnError } from '@/lib/useFocusOnError'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

export const Route = createFileRoute('/_auth/setup')({
  component: SetupPage,
})

function SetupPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('auth.setup.title', { product: brand.productName }))
  const token = useFragmentToken()
  const router = useRouter()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const [draft, setDraft] = useState<AccountDraft>(emptyDraft)
  const [mismatch, setMismatch] = useState<object | null>(null)
  // The answer holds the DM's recovery key, shown once before the app opens (ADR-157).
  const [created, setCreated] = useState<SignedInWithKey | null>(null)

  const setup = useMutation({
    mutationFn: () =>
      unwrap(
        fetchClient.POST('/api/v1/auth/setup', {
          body: {
            token: token ?? '',
            username: draft.username,
            displayName: draft.displayName,
            password: draft.password,
          },
        }),
      ),
    onSuccess: setCreated,
  })
  const error = setup.error ? toMessage(setup.error) : undefined
  const formRef = useFocusOnError(mismatch ?? setup.error)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    const matches = passwordsMatch(draft)
    setMismatch(matches ? null : {})
    if (matches) setup.mutate()
  }

  if (created) {
    return (
      <>
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('auth.setup.keyTitle')}</h1>
        <p className="mt-2 text-muted">{t('auth.setup.keyIntro')}</p>
        <div className="mt-6">
          <RecoveryKeyNotice
            recoveryKey={created.recoveryKey}
            continueLabel={t('auth.recoveryKey.continue')}
            onContinue={() => {
              startSession(queryClient, created.account)
              void router.navigate({ to: '/' })
            }}
          />
        </div>
      </>
    )
  }

  return (
    <>
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">
        {t('auth.setup.title', { product: brand.productName })}
      </h1>
      <p className="mt-2 text-muted">{t('auth.setup.intro')}</p>
      {token ? (
        <form ref={formRef} onSubmit={submit} className="mt-6 flex flex-col gap-4" noValidate>
          {error && !error.field ? <Alert tone="error">{error.message}</Alert> : null}
          <AccountFields draft={draft} onChange={setDraft} error={error} mismatch={Boolean(mismatch)} />
          <Button type="submit" variant="primary" disabled={setup.isPending}>
            {t('auth.setup.submit')}
          </Button>
        </form>
      ) : (
        <div className="mt-6 flex flex-col gap-4">
          <Alert>{t('auth.setup.missingToken')}</Alert>
          <Link to="/login" className="text-sm text-verdigris underline underline-offset-4">
            {t('auth.signInInstead')}
          </Link>
        </div>
      )}
    </>
  )
}
