import { useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type AssistantModule, assistantModuleQuery, useSetAssistantModule } from '@/api/assistantModule'
import { useViewerScope } from '@/api/viewer'
import { AssistantCloud } from '@/components/admin/AssistantCloud'
import { AssistantInstaller } from '@/components/admin/AssistantInstaller'
import { AssistantLocalSetup } from '@/components/admin/AssistantLocalSetup'
import { ModuleCard, ModuleSwitch } from '@/components/admin/ModuleCard'
import { Alert } from '@/components/ui/alert'
import { useErrorMessage } from '@/lib/errors'

/**
 * The Assistant on Admin → Modules (ADR-155): the master switch, where the model runs (a server of
 * your own, set up by the host or installed here, or the Claude API in the cloud) and what the DM
 * has to know before turning the cloud on.
 */
export function AssistantCard() {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const query = useQuery({ ...assistantModuleQuery(scope), enabled: scope.isDm })
  const toggle = useSetAssistantModule()
  const module = query.data

  // Switching on needs a model: the host's server, one installed here, or the cloud.
  const canSwitchOn = module
    ? module.local.source !== 'none' || (module.cloud.enabled && module.cloud.keySet)
    : false

  return (
    <ModuleCard title={t('admin.modules.assistant.title')}>
      {query.error ? (
        <Alert tone="error">
          {t('admin.modules.assistant.loadFailed')} {toMessage(query.error).message}
        </Alert>
      ) : null}
      {toggle.error ? <Alert tone="error">{toMessage(toggle.error).message}</Alert> : null}
      <ModuleSwitch
        label={t('admin.modules.assistant.switch.label')}
        stateLabel={
          module?.enabled ? t('admin.modules.assistant.state.on') : t('admin.modules.assistant.state.off')
        }
        hint={t('admin.modules.assistant.switch.hint')}
        checked={module?.enabled ?? false}
        disabled={!module || toggle.isPending || (!module.enabled && !canSwitchOn)}
        onToggle={() => module && toggle.mutate(!module.enabled)}
      />
      {module ? (
        <>
          <p className="text-sm">
            <span className="font-medium">{t('admin.modules.assistant.provider.label')}</span>{' '}
            {t(`admin.modules.assistant.provider.${module.provider}`)}
          </p>
          {module.enabled && !module.available ? (
            <Alert>{t('admin.modules.assistant.notAvailable')}</Alert>
          ) : null}
          <LocalModel module={module} />
          <AssistantCloud module={module} />
        </>
      ) : null}
    </ModuleCard>
  )
}

/**
 * The model on a server of the DM's own: which model, where it runs (this server or another
 * computer, ADR-161), what the probe found, and the module manager's install.
 */
function LocalModel({ module }: { module: AssistantModule }) {
  const { t } = useTranslation()
  const local = module.local
  const [dirty, setDirty] = useState(false)
  const modelMissing = local.reachable === true && local.modelReady === false
  const modelName = local.models.find((option) => option.id === local.modelId)?.name ?? local.model
  return (
    <section
      aria-label={t('admin.modules.assistant.local.title')}
      className="flex flex-col gap-3 border-t border-line pt-4"
    >
      <h3 className="font-serif text-lg font-semibold">{t('admin.modules.assistant.local.title')}</h3>
      <AssistantLocalSetup
        key={`${local.modelId ?? ''}|${local.remoteUrl ?? ''}`}
        local={local}
        onDirtyChange={setDirty}
      />
      {local.source === 'none' ? (
        <>
          <p className="text-sm">{t('admin.modules.assistant.local.source.none')}</p>
          <p className="max-w-[68ch] text-sm text-muted">{t('admin.modules.assistant.local.none')}</p>
        </>
      ) : (
        <>
          <p className="text-sm">
            {t(`admin.modules.assistant.local.source.${local.source}`, { host: local.host ?? '' })}
          </p>
          <ul className="flex list-disc flex-col gap-1 pl-5 text-sm">
            {local.reachable === true ? <li>{t('admin.modules.assistant.local.reachable')}</li> : null}
            {local.version && local.toolsSupported !== false ? (
              <li>{t('admin.modules.assistant.local.version', { version: local.version })}</li>
            ) : null}
            {local.toolsSupported === false ? (
              <li>{t('admin.modules.assistant.local.versionOld', { version: local.version ?? '' })}</li>
            ) : null}
            {local.modelReady === true ? (
              <li>{t('admin.modules.assistant.local.modelReady', { model: modelName })}</li>
            ) : null}
          </ul>
          {local.reachable === false ? (
            <Alert tone="error">
              {t('admin.modules.assistant.local.unreachable')}
              {local.source === 'env' ? ` ${t('admin.modules.assistant.local.restartHint')}` : ''}
            </Alert>
          ) : null}
          {modelMissing && local.source === 'manager' ? (
            <p className="text-sm">
              {t('admin.modules.assistant.local.modelMissingManaged', { model: modelName })}
            </p>
          ) : modelMissing ? (
            <div className="flex flex-col gap-1">
              <p className="text-sm">
                {t(
                  local.source === 'remote'
                    ? 'admin.modules.assistant.local.modelMissingRemote'
                    : 'admin.modules.assistant.local.modelMissing',
                  { model: modelName },
                )}
              </p>
              <code className="w-fit max-w-full rounded-sm bg-bg px-2 py-1 text-sm break-all">
                {`ollama pull ${local.model}`}
              </code>
            </div>
          ) : null}
        </>
      )}
      <AssistantInstaller
        source={local.source}
        modelMissing={modelMissing}
        model={local.models.find((option) => option.id === local.modelId)}
        unsaved={dirty}
        remote={Boolean(local.remoteUrl)}
      />
    </section>
  )
}
