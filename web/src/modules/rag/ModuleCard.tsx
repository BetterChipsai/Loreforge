import { useMutation, useQuery } from '@tanstack/react-query'
import { useTranslation } from 'react-i18next'

import { installerWorking } from '@/api/assistantInstaller'
import { useViewerScope } from '@/api/viewer'
import { ModuleCard, ModuleSwitch } from '@/components/admin/ModuleCard'
import { Alert } from '@/components/ui/alert'

import { ragModuleQuery, ragStatusQuery, setRagModule } from './api/client'
import { useRagErrorMessage } from './errors'
import { RagInstallerPanel } from './Installer'
import { useApplyModule } from './useApplyModule'

/**
 * Sourcebooks on Admin → Modules (ADR-147, ADR-153). With the module manager on the server, the DM
 * installs and uninstalls it here; once it is installed (or set up by hand with `RAG_URL` and
 * `RAG_TOKEN`), one switch turns it on and off. Off, the module's page, link and routes are gone;
 * the library stays with the service.
 */
export default function RagModuleCard() {
  const { t } = useTranslation('rag')
  const scope = useViewerScope()
  const toMessage = useRagErrorMessage()
  const apply = useApplyModule()
  const module = useQuery({ ...ragModuleQuery(scope), enabled: scope.isDm })
  const toggle = useMutation({
    mutationFn: setRagModule,
    // The reply is the module as it is now, cached under the scope the request was sent as.
    onMutate: () => ({ scope }),
    onSuccess: (data, _enabled, context) => apply(context.scope, data),
  })

  const data = module.data
  const enabled = data?.enabled ?? false
  const installer = data?.installer
  const runs = installer?.state === 'installed' || installer?.state === 'starting'
  // Set up by hand, it can always be switched on; with the manager, once it is installed.
  const canSwitchOn = (data?.configured ?? false) || runs
  // With the manager and nothing installed, Install comes first; on, it can always be switched off.
  const showSwitch = !installer || canSwitchOn || enabled
  // Sourcebooks asks for the Assistant's model (ADR-161): whether its model server has it. Its
  // routes answer only while it is on.
  const status = useQuery({ ...ragStatusQuery(scope), enabled: scope.isDm && enabled && runs })
  const llm = status.data?.reachable ? status.data.llm : undefined
  const missingModel = llm?.modelReady === false ? (llm.model ?? undefined) : undefined
  return (
    <ModuleCard title={t('name')}>
      {module.error ? (
        <Alert tone="error">
          {t('module.loadFailed')} {toMessage(module.error)}
        </Alert>
      ) : null}
      {toggle.error ? <Alert tone="error">{toMessage(toggle.error)}</Alert> : null}
      {showSwitch ? (
        <ModuleSwitch
          label={t('module.switch')}
          stateLabel={enabled ? t('module.on') : t('module.off')}
          hint={t('module.hint')}
          checked={enabled}
          disabled={!data || toggle.isPending || installerWorking(installer) || (!enabled && !canSwitchOn)}
          onToggle={() => toggle.mutate(!enabled)}
        />
      ) : null}
      {data && !data.configured && !installer ? <Alert>{t('module.notConfigured')}</Alert> : null}
      {installer ? <RagInstallerPanel installer={installer} missingModel={missingModel} /> : null}
    </ModuleCard>
  )
}
