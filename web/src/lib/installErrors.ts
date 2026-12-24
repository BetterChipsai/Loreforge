import { useTranslation } from 'react-i18next'

import { ApiRequestError } from '@/api/client'

import { useErrorMessage } from './errors'

/**
 * The command that starts the module manager. It is part of the default compose file, so it runs
 * with every `up`; the card shows this when it does not answer (ADR-158).
 */
export const START_MANAGER = 'docker compose up -d --build'

/**
 * The logs that say why Loreforge can't use the manager when starting it changes nothing: the
 * manager's own, and Loreforge's line on what failed (such as a token it can't read).
 */
export const MANAGER_LOGS = 'docker compose logs --tail 40 module-manager loreforge'

/**
 * Why starting an install or uninstall failed (shared by the Assistant's model server and
 * Sourcebooks). `fallback` words every other error; without it the app's own messages are used.
 */
export function useInstallErrorMessage(fallback?: (error: unknown) => string): (error: unknown) => string {
  const { t } = useTranslation()
  const generic = useErrorMessage()
  return (error) => {
    if (error instanceof ApiRequestError) {
      if (error.status === 409 && error.code === 'busy') return t('admin.modules.install.busy')
      if (error.status === 503) return t('admin.modules.install.managerUnavailable')
    }
    return fallback ? fallback(error) : generic(error).message
  }
}

/**
 * The install stopped because the shared model server is too old or off the Assistant's network:
 * the card then shows the command that moves it (`UpgradeCommand`).
 */
export function needsUpgrade(code: string | undefined): boolean {
  return code === 'ollamaOutdated' || code === 'ollamaNetwork'
}
