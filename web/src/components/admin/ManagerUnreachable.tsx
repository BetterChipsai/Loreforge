import { useTranslation } from 'react-i18next'

import { Alert } from '@/components/ui/alert'
import { MANAGER_LOGS, START_MANAGER } from '@/lib/installErrors'

/**
 * Loreforge can't use the module manager, for any module it installs: the card's
 * own words on what can't be done here, the command that starts the manager, and the one that shows
 * the logs. Starting it changes nothing when it runs but can't be used, such as a token Loreforge
 * can't read; the logs say so.
 */
export function ManagerUnreachable({ message }: { message: string }) {
  const { t } = useTranslation()
  return (
    <div className="flex flex-col gap-2">
      <Alert>{message}</Alert>
      <Command text={START_MANAGER} />
      <p className="text-sm text-muted">{t('admin.modules.install.stillUnreachable')}</p>
      <Command text={MANAGER_LOGS} />
    </div>
  )
}

/** A command to run on the server. */
export function Command({ text }: { text: string }) {
  return <code className="w-fit max-w-full rounded-sm bg-bg px-2 py-1 text-sm break-all">{text}</code>
}
