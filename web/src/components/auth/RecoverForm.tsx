import { useMutation } from '@tanstack/react-query'
import { type FormEvent, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import type { SignedInWithKey } from '@/api/session'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { passwordsMatch } from '@/lib/accountDraft'
import { useErrorMessage } from '@/lib/errors'
import { useFocusOnError } from '@/lib/useFocusOnError'

/**
 * A DM sets a new password with their recovery key (ADR-157). On success the server has signed
 * them in and sent the key that replaces the one they used.
 */
export function RecoverForm({ onRecovered }: { onRecovered: (result: SignedInWithKey) => void }) {
  const { t } = useTranslation()
  const toMessage = useErrorMessage()
  const [username, setUsername] = useState('')
  const [recoveryKey, setRecoveryKey] = useState('')
  const [password, setPassword] = useState('')
  const [confirm, setConfirm] = useState('')
  const [mismatch, setMismatch] = useState<object | null>(null)

  const recover = useMutation({
    mutationFn: () =>
      unwrap(fetchClient.POST('/api/v1/auth/recover', { body: { username, recoveryKey, password } })),
    onSuccess: onRecovered,
  })
  const error = recover.error ? toMessage(recover.error) : undefined
  const formRef = useFocusOnError(mismatch ?? recover.error)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    const matches = passwordsMatch({ password, confirm })
    setMismatch(matches ? null : {})
    if (matches) recover.mutate()
  }

  return (
    <form ref={formRef} onSubmit={submit} className="flex flex-col gap-4" noValidate>
      {error && error.field !== 'password' ? <Alert tone="error">{error.message}</Alert> : null}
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
      <Field label={t('auth.forgot.key')} hint={t('auth.forgot.keyHint')}>
        <Input
          name="recoveryKey"
          autoComplete="off"
          autoCapitalize="characters"
          spellCheck={false}
          required
          className="font-mono"
          value={recoveryKey}
          onChange={(event) => setRecoveryKey(event.target.value)}
        />
      </Field>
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
      <Field label={t('auth.confirmPassword')} error={mismatch ? t('auth.passwordMismatch') : undefined}>
        <Input
          name="confirm"
          type="password"
          autoComplete="new-password"
          required
          value={confirm}
          onChange={(event) => setConfirm(event.target.value)}
        />
      </Field>
      <Button type="submit" variant="primary" disabled={recover.isPending}>
        {t('auth.forgot.submit')}
      </Button>
    </form>
  )
}
