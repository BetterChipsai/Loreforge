import { useQueryClient } from '@tanstack/react-query'
import { createFileRoute, Link, useRouter } from '@tanstack/react-router'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type SignedInWithKey, startSession } from '@/api/session'
import { RecoverForm } from '@/components/auth/RecoverForm'
import { RecoveryKeyNotice } from '@/components/RecoveryKeyNotice'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

export const Route = createFileRoute('/_auth/forgot-password')({
  component: ForgotPasswordPage,
})

/** Players are sent to their DM; a DM sets a new password with their recovery key (ADR-157). */
function ForgotPasswordPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('auth.forgot.title'))
  const router = useRouter()
  const queryClient = useQueryClient()
  const [recovered, setRecovered] = useState<SignedInWithKey | null>(null)

  if (recovered) {
    return (
      <>
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('auth.forgot.doneTitle')}</h1>
        <p className="mt-2 text-muted">{t('auth.forgot.doneIntro')}</p>
        <div className="mt-6">
          <RecoveryKeyNotice
            recoveryKey={recovered.recoveryKey}
            continueLabel={t('auth.recoveryKey.continue')}
            onContinue={() => {
              startSession(queryClient, recovered.account)
              void router.navigate({ to: '/' })
            }}
          />
        </div>
      </>
    )
  }

  return (
    <>
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('auth.forgot.title')}</h1>
      <p className="mt-2 text-muted">{t('auth.forgot.players')}</p>
      <p className="mt-2 text-muted">{t('auth.forgot.intro')}</p>
      <div className="mt-6">
        <RecoverForm onRecovered={setRecovered} />
      </div>
      <p className="mt-6 text-sm text-muted">{t('auth.forgot.lost')}</p>
      <Link to="/login" className="mt-4 inline-block text-sm text-verdigris underline underline-offset-4">
        {t('auth.signInInstead')}
      </Link>
    </>
  )
}
