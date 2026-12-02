import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useTranslation } from 'react-i18next'

import { useViewerScope } from '@/api/viewer'
import { ModuleCard, ModuleSwitch } from '@/components/admin/ModuleCard'
import { Alert } from '@/components/ui/alert'

import { ragKeys, ragModuleQuery, setRagModule } from './api/client'
import { useRagErrorMessage } from './errors'

/**
 * Sourcebooks on Admin → Modules (ADR-147): one switch. Off, the module's page, link and routes are
 * gone; the library stays with the service. It can only be switched on once the service is set up.
 */
export default function RagModuleCard() {
  const { t } = useTranslation('rag')
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useRagErrorMessage()
  const module = useQuery({ ...ragModuleQuery(scope), enabled: scope.isDm })
  const toggle = useMutation({
    mutationFn: setRagModule,
    // The reply is the switch as it is now, cached under the scope the request was sent as.
    onMutate: () => ({ scope }),
    onSuccess: (data, _enabled, context) => {
      queryClient.setQueryData(ragKeys.module(context.scope), data)
      // Everything the module showed before belongs to the old state.
      void queryClient.invalidateQueries({
        queryKey: ragKeys.all(context.scope),
        predicate: (query) => query.queryKey[3] !== 'module',
      })
    },
  })

  const data = module.data
  const enabled = data?.enabled ?? false
  return (
    <ModuleCard title={t('name')}>
      {module.error ? (
        <Alert tone="error">
          {t('module.loadFailed')} {toMessage(module.error)}
        </Alert>
      ) : null}
      {toggle.error ? <Alert tone="error">{toMessage(toggle.error)}</Alert> : null}
      <ModuleSwitch
        label={t('module.switch')}
        stateLabel={enabled ? t('module.on') : t('module.off')}
        hint={t('module.hint')}
        checked={enabled}
        // Off and not set up, there is nothing to switch on; on, it can always be switched off.
        disabled={!data || toggle.isPending || (!enabled && !data.configured)}
        onToggle={() => toggle.mutate(!enabled)}
      />
      {data && !data.configured ? <Alert>{t('module.notConfigured')}</Alert> : null}
    </ModuleCard>
  )
}
