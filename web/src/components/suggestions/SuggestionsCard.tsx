import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useTranslation } from 'react-i18next'

import { assistantModuleQuery } from '@/api/assistantModule'
import { setSuggestionsModule, suggestionsModuleQuery } from '@/api/suggestions'
import { useViewerScope } from '@/api/viewer'
import { CloudBadge } from '@/components/admin/CloudBadge'
import { ModuleCard, ModuleSwitch } from '@/components/admin/ModuleCard'
import { Alert } from '@/components/ui/alert'
import { useErrorMessage } from '@/lib/errors'

/** Admin → Modules: the DM suggestions switch (ADR-156). */
export function SuggestionsCard() {
  const { t } = useTranslation('suggestions')
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const status = useQuery({ ...suggestionsModuleQuery, enabled: scope.isDm })
  // Suggestions follow the Assistant's model: they go to the cloud exactly when a DM switched the
  // cloud model on, the host allows it and a key is stored (the Assistant's switch does not matter).
  const assistant = useQuery({ ...assistantModuleQuery(scope), enabled: scope.isDm })
  const cloud = assistant.data?.cloud
  const toCloud = Boolean(cloud?.allowed && cloud.enabled && cloud.keySet)
  const toggle = useMutation({
    mutationFn: setSuggestionsModule,
    onSuccess: (view) => queryClient.setQueryData(suggestionsModuleQuery.queryKey, view),
    onSettled: () => queryClient.invalidateQueries({ queryKey: suggestionsModuleQuery.queryKey }),
  })

  const enabled = status.data?.enabled ?? false
  const modelAvailable = status.data?.modelAvailable ?? false

  return (
    <ModuleCard title={t('module.title')}>
      {toCloud ? (
        <div>
          <CloudBadge label={t('module.cloudBadge')} />
        </div>
      ) : null}
      {status.error ? <Alert tone="error">{toMessage(status.error).message}</Alert> : null}
      {toggle.error ? <Alert tone="error">{toMessage(toggle.error).message}</Alert> : null}
      <ModuleSwitch
        label={t('module.switch')}
        stateLabel={enabled ? t('module.on') : t('module.off')}
        hint={t('module.hint')}
        checked={enabled}
        // Without a model it can still be switched off, never on.
        disabled={!status.data || toggle.isPending || (!enabled && !modelAvailable)}
        onToggle={() => toggle.mutate(!enabled)}
      />
      {status.data && !modelAvailable ? <Alert tone="info">{t('module.noModel')}</Alert> : null}
    </ModuleCard>
  )
}
