import { useTranslation } from 'react-i18next'

import { Alert } from '@/components/ui/alert'

/**
 * The one command an owner runs by hand to move the shared model server to the Ollama this release
 * needs (ADR-155, ADR-159). It names the services and keeps `--no-deps`, so compose never recreates
 * the Sourcebooks service, whose token the module manager keeps. `xtask` checks that every copy of
 * it has both.
 */
const UPGRADE = 'up -d --build --no-deps module-manager rag-ollama loreforge'
const UPGRADE_COMMAND = `docker compose --profile rag ${UPGRADE}`
const UPGRADE_COMMAND_GPU = `docker compose -f docker-compose.yml -f modules/dnd-rag/compose.gpu.yml --profile rag ${UPGRADE}`

/** The command the host runs once, when the model server is too old or off the Assistant's network. */
export function UpgradeCommand() {
  const { t } = useTranslation()
  return (
    <Alert tone="warning">
      <div className="flex min-w-0 flex-col gap-2">
        <p>{t('admin.modules.install.outdated.body')}</p>
        <code className="block max-w-full rounded-sm bg-bg px-2 py-1 text-sm break-all">
          {UPGRADE_COMMAND}
        </code>
        <p>{t('admin.modules.install.outdated.gpu')}</p>
        <code className="block max-w-full rounded-sm bg-bg px-2 py-1 text-sm break-all">
          {UPGRADE_COMMAND_GPU}
        </code>
      </div>
    </Alert>
  )
}
