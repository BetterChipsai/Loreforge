import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useTranslation } from 'react-i18next'

import { installerWorking, listedInstallerQuery, useModuleChanged } from '@/api/listedModules'
import { useViewerScope } from '@/api/viewer'
import { ModuleCard, ModuleSwitch } from '@/components/admin/ModuleCard'
import { ModuleInstallPanel } from '@/components/admin/ModuleInstallPanel'
import { Alert } from '@/components/ui/alert'

import { ApiRequestError, ragKeys, ragModuleQuery, ragStatusQuery, setRagModule } from './api/client'
import { useRagErrorMessage } from './errors'

const KEY = 'sourcebooks'

/**
 * Sourcebooks on Admin → Modules (ADR-147, ADR-163). The module manager installs, updates and
 * uninstalls it here, like every module that comes with the releases; once it is installed (or set up
 * by hand with `RAG_URL` and `RAG_TOKEN`, and then there is nothing to install), one switch turns it
 * on and off. Off, the module's page, link and routes are gone; the library stays with the service.
 */
export default function RagModuleCard() {
  const { t } = useTranslation('rag')
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useRagErrorMessage()
  const changed = useModuleChanged(KEY)
  const module = useQuery({ ...ragModuleQuery(scope), enabled: scope.isDm })
  const data = module.data
  const byHand = data?.configured ?? false
  const managed = data !== undefined && !byHand
  const query = useQuery({ ...listedInstallerQuery(scope, KEY), enabled: scope.isDm && managed })
  const toggle = useMutation({
    mutationFn: setRagModule,
    // The reply is the module as it is now, cached under the scope the request was sent as.
    onMutate: () => ({ scope }),
    onSuccess: (reply, _enabled, context) => {
      queryClient.setQueryData(ragKeys.module(context.scope), reply)
      changed(context.scope)
    },
  })

  const enabled = data?.enabled ?? false
  const installer = managed ? query.data : undefined
  // Without MODMAN_URL there is no manager to install it with.
  const noManager = managed && query.error instanceof ApiRequestError && query.error.status === 503
  const runs = installer?.state === 'installed' || installer?.state === 'starting'
  const canSwitchOn = byHand || runs
  // Sourcebooks asks for the Assistant's model (ADR-161): whether its model server has it, and
  // whether this Loreforge and the service fit together. Its routes answer only while it is on.
  const status = useQuery({ ...ragStatusQuery(scope), enabled: scope.isDm && enabled && canSwitchOn })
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
      {/* With nothing installed, Install comes first; on, it can always be switched off. */}
      {canSwitchOn || enabled || noManager ? (
        <ModuleSwitch
          label={t('module.switch')}
          stateLabel={enabled ? t('module.on') : t('module.off')}
          hint={t('module.hint')}
          checked={enabled}
          disabled={!data || toggle.isPending || installerWorking(installer) || (!enabled && !canSwitchOn)}
          onToggle={() => toggle.mutate(!enabled)}
        />
      ) : null}
      {noManager ? <Alert>{t('module.notConfigured')}</Alert> : null}
      {status.data?.outdated ? (
        <Alert>{byHand ? t('install.outdatedByHand') : t('install.outdated')}</Alert>
      ) : null}
      {missingModel && managed && installer?.state === 'installed' ? (
        <Alert>{t('install.modelMissing', { model: missingModel })}</Alert>
      ) : null}
      {managed && !noManager ? (
        <ModuleInstallPanel
          moduleKey={KEY}
          name={t('name')}
          texts={{
            install: t('install.install'),
            installIntro: t('install.intro'),
            uninstallBody: t('install.uninstallBody'),
            deleteLibrary: t('install.deleteLibrary'),
            libraryOnHost: t('install.libraryOnHost'),
          }}
          modelMissing={missingModel !== undefined}
        />
      ) : null}
    </ModuleCard>
  )
}
