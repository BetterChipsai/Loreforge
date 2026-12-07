import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { type FormEvent, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { RecoveryKeyNotice } from '@/components/RecoveryKeyNotice'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { useErrorMessage } from '@/lib/errors'
import { useDateTime } from '@/lib/format'
import { useFocusOnError } from '@/lib/useFocusOnError'

const statusKey = ['account', 'recovery-key'] as const

/**
 * A DM's recovery key (ADR-157): when it was made, and making a new one, which replaces it. The
 * key is shown once, right after it is made; the server never shows it again.
 */
export function RecoveryKeySection({ id, title }: { id: string; title: string }) {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const formatDate = useDateTime()
  const toMessage = useErrorMessage()
  const [asking, setAsking] = useState(false)
  const [password, setPassword] = useState('')
  // The key just made, and whether it replaced one (so the old one stopped working).
  const [shown, setShown] = useState<{ key: string; replaced: boolean } | null>(null)

  const status = useQuery({
    queryKey: statusKey,
    queryFn: () => unwrap(fetchClient.GET('/api/v1/account/recovery-key')),
  })

  const create = useMutation({
    mutationFn: () =>
      unwrap(fetchClient.POST('/api/v1/account/recovery-key', { body: { currentPassword: password } })),
    onSuccess: (created) => {
      setShown({ key: created.recoveryKey, replaced: Boolean(status.data?.createdAt) })
      setAsking(false)
      setPassword('')
      queryClient.setQueryData(statusKey, { createdAt: created.createdAt })
    },
  })
  const error = create.error ? toMessage(create.error) : undefined
  const formRef = useFocusOnError(create.error)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    create.mutate()
  }

  const createdAt = status.data?.createdAt

  return (
    <section aria-labelledby={id} className="border-t border-line pt-6">
      <h2 id={id} className="font-serif text-xl font-semibold">
        {title}
      </h2>
      <div className="mt-4 flex flex-col gap-4">
        <p className="max-w-[68ch] text-sm text-muted">{t('account.recoveryKey.intro')}</p>
        {shown ? (
          <>
            <Alert tone="success">
              {shown.replaced ? t('account.recoveryKey.replaced') : t('account.recoveryKey.created')}
            </Alert>
            <RecoveryKeyNotice
              recoveryKey={shown.key}
              continueLabel={t('account.recoveryKey.done')}
              onContinue={() => setShown(null)}
            />
          </>
        ) : status.isPending ? (
          <p role="status" className="text-sm text-muted">
            {t('common.loading')}
          </p>
        ) : status.isError ? (
          <Alert tone="error">{toMessage(status.error).message}</Alert>
        ) : (
          <>
            {createdAt ? (
              <p className="text-sm">{t('account.recoveryKey.createdAt', { date: formatDate(createdAt) })}</p>
            ) : (
              <Alert>{t('account.recoveryKey.none')}</Alert>
            )}
            {createdAt ? (
              <p className="max-w-[68ch] text-sm text-muted">{t('account.recoveryKey.replaceHint')}</p>
            ) : null}
            {asking ? (
              <form ref={formRef} onSubmit={submit} className="flex flex-col gap-4" noValidate>
                {error && error.field !== 'currentPassword' ? (
                  <Alert tone="error">{error.message}</Alert>
                ) : null}
                <Field
                  label={t('account.password.current')}
                  hint={t('account.recoveryKey.passwordHint')}
                  error={error?.field === 'currentPassword' ? error.message : undefined}
                >
                  <Input
                    name="recoveryKeyPassword"
                    type="password"
                    autoComplete="current-password"
                    required
                    value={password}
                    onChange={(event) => setPassword(event.target.value)}
                  />
                </Field>
                <div className="flex gap-2">
                  <Button type="submit" variant="primary" disabled={create.isPending}>
                    {t('account.recoveryKey.create')}
                  </Button>
                  <Button
                    variant="secondary"
                    onClick={() => {
                      setAsking(false)
                      setPassword('')
                      create.reset()
                    }}
                  >
                    {t('common.cancel')}
                  </Button>
                </div>
              </form>
            ) : (
              <div>
                <Button onClick={() => setAsking(true)}>
                  {createdAt ? t('account.recoveryKey.createNew') : t('account.recoveryKey.create')}
                </Button>
              </div>
            )}
          </>
        )}
      </div>
    </section>
  )
}
