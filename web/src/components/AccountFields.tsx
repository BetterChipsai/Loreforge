import { useTranslation } from 'react-i18next'

import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import type { AccountDraft } from '@/lib/accountDraft'
import type { FormError } from '@/lib/errors'

/** Username, display name and password (twice) for creating an account. */
export function AccountFields({
  draft,
  onChange,
  error,
  mismatch,
}: {
  draft: AccountDraft
  onChange: (draft: AccountDraft) => void
  error: FormError | undefined
  mismatch: boolean
}) {
  const { t } = useTranslation()
  const fieldError = (field: string) => (error?.field === field ? error.message : undefined)
  const set = (key: keyof AccountDraft) => (event: { target: { value: string } }) =>
    onChange({ ...draft, [key]: event.target.value })

  return (
    <>
      <Field label={t('auth.username')} hint={t('auth.usernameHint')} error={fieldError('username')}>
        <Input
          name="username"
          autoComplete="username"
          autoCapitalize="none"
          spellCheck={false}
          required
          value={draft.username}
          onChange={set('username')}
        />
      </Field>
      <Field label={t('auth.displayName')} hint={t('auth.displayNameHint')} error={fieldError('displayName')}>
        <Input
          name="displayName"
          autoComplete="nickname"
          required
          value={draft.displayName}
          onChange={set('displayName')}
        />
      </Field>
      <Field label={t('auth.password')} hint={t('auth.passwordHint')} error={fieldError('password')}>
        <Input
          name="password"
          type="password"
          autoComplete="new-password"
          required
          value={draft.password}
          onChange={set('password')}
        />
      </Field>
      <Field label={t('auth.confirmPassword')} error={mismatch ? t('auth.passwordMismatch') : undefined}>
        <Input
          name="confirm"
          type="password"
          autoComplete="new-password"
          required
          value={draft.confirm}
          onChange={set('confirm')}
        />
      </Field>
    </>
  )
}
