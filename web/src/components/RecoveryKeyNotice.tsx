import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { Button } from '@/components/ui/button'
import { CopyField } from '@/components/ui/copy-field'

/**
 * A DM's new recovery key, shown once (ADR-157): the key to copy, where to keep it, and a button
 * that stays off until the DM says they saved it.
 */
export function RecoveryKeyNotice({
  recoveryKey,
  continueLabel,
  onContinue,
}: {
  recoveryKey: string
  continueLabel: string
  onContinue: () => void
}) {
  const { t } = useTranslation()
  const keepId = useId()
  const [saved, setSaved] = useState(false)
  return (
    <div className="flex flex-col gap-4">
      <CopyField label={t('auth.recoveryKey.label')} value={recoveryKey} />
      <p id={keepId} className="text-sm text-muted">
        {t('auth.recoveryKey.keep')}
      </p>
      <label className="flex items-start gap-2 text-sm">
        <input
          type="checkbox"
          className="mt-1"
          aria-describedby={keepId}
          checked={saved}
          onChange={(event) => setSaved(event.target.checked)}
        />
        <span>{t('auth.recoveryKey.saved')}</span>
      </label>
      <div>
        <Button variant="primary" disabled={!saved} onClick={onContinue}>
          {continueLabel}
        </Button>
      </div>
    </div>
  )
}
