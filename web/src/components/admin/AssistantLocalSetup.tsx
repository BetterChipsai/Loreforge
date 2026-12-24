import { useEffect, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type AssistantLocal, type LocalModelOption, useSetAssistantLocal } from '@/api/assistantModule'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { useBytes } from '@/lib/bytes'
import { useErrorMessage } from '@/lib/errors'

type Where = 'here' | 'remote'

/**
 * Which model the Assistant asks a model server of your own for, and where that server runs
 * (ADR-161): this server's own, installed by the module manager, or another computer in the
 * network that runs Ollama. The list of models comes with Loreforge, so an update can add or
 * retire models. Saving changes nothing else: a model that isn't downloaded yet shows as such.
 *
 * Give it a `key` made of the saved choice, so it starts over from what was saved.
 */
export function AssistantLocalSetup({
  local,
  onDirtyChange,
}: {
  local: AssistantLocal
  /** Whether the form differs from what is saved: an install waits until it is saved. */
  onDirtyChange?: (dirty: boolean) => void
}) {
  const { t } = useTranslation()
  const bytes = useBytes()
  const toMessage = useErrorMessage()
  const save = useSetAssistantLocal()
  const whereName = useId()
  const savedModel = local.modelId ?? local.models[0]?.id ?? ''
  const savedRemote = local.remoteUrl ?? null
  const [model, setModel] = useState(savedModel)
  const [where, setWhere] = useState<Where>(savedRemote ? 'remote' : 'here')
  const [address, setAddress] = useState(savedRemote ?? '')

  const handSetServer = local.source === 'env'
  const remote = where === 'remote' ? address.trim() : null
  const dirty = model !== savedModel || remote !== savedRemote
  useEffect(() => onDirtyChange?.(dirty), [dirty, onDirtyChange])

  const picked = local.models.find((option) => option.id === model)
  const inUse = local.models.find((option) => option.id === local.modelId)
  const insteadOf = (option: LocalModelOption) =>
    local.models.find((other) => other.id === option.useInstead)?.name ?? option.useInstead ?? ''
  const error = save.error ? toMessage(save.error) : undefined

  return (
    <form
      className="flex flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate({ model, remoteUrl: remote })
      }}
    >
      {local.modelSetByHost ? (
        <p className="text-sm">{t('admin.modules.assistant.setup.hostModel', { model: local.model })}</p>
      ) : (
        <Field
          label={t('admin.modules.assistant.setup.model')}
          hint={t('admin.modules.assistant.setup.modelHint')}
          error={error?.field === 'model' ? error.message : undefined}
        >
          <select
            name="model"
            className="h-10 max-w-full rounded-sm border border-control-border bg-surface px-2 text-sm"
            value={model}
            onChange={(event) => setModel(event.target.value)}
          >
            {local.models.map((option) => (
              <option key={option.id} value={option.id}>
                {t('admin.modules.assistant.setup.modelOption', {
                  name: option.name,
                  download: bytes(option.downloadBytes),
                  memory: bytes(option.memoryBytes),
                })}
                {option.recommended ? ` ${t('admin.modules.assistant.setup.recommended')}` : ''}
                {option.retired ? ` ${t('admin.modules.assistant.setup.retired')}` : ''}
              </option>
            ))}
          </select>
        </Field>
      )}
      {local.choiceRemoved ? (
        <Alert tone="warning">
          {t('admin.modules.assistant.setup.choiceRemoved', { model: inUse?.name ?? local.model })}
        </Alert>
      ) : null}
      {!local.modelSetByHost && inUse?.retired ? (
        <Alert tone="warning">
          {t('admin.modules.assistant.setup.retiredInUse', { name: inUse.name, instead: insteadOf(inUse) })}
        </Alert>
      ) : null}
      {!local.modelSetByHost && picked?.needsNewerOllama ? (
        <Alert tone="warning">
          {t('admin.modules.assistant.setup.needsNewer', {
            name: picked.name,
            version: picked.minOllama,
            current: local.version ?? '',
          })}
        </Alert>
      ) : null}
      {handSetServer ? null : (
        <fieldset className="flex flex-col gap-2">
          <legend className="text-sm font-medium">{t('admin.modules.assistant.setup.where')}</legend>
          {(['here', 'remote'] as const).map((option) => (
            <label key={option} className="flex items-start gap-2 text-sm">
              <input
                type="radio"
                className="mt-1"
                name={whereName}
                value={option}
                checked={where === option}
                onChange={() => setWhere(option)}
              />
              <span>{t(`admin.modules.assistant.setup.${option}`)}</span>
            </label>
          ))}
        </fieldset>
      )}
      {!handSetServer && where === 'remote' ? (
        <>
          <Field
            label={t('admin.modules.assistant.setup.address')}
            hint={t('admin.modules.assistant.setup.addressHint')}
            error={error?.field === 'remoteUrl' ? error.message : undefined}
          >
            <Input
              name="remoteUrl"
              required
              maxLength={255}
              autoComplete="off"
              spellCheck={false}
              placeholder="192.168.1.50"
              value={address}
              onChange={(event) => setAddress(event.target.value)}
            />
          </Field>
          <p className="max-w-[68ch] text-sm text-muted">{t('admin.modules.assistant.setup.remoteNote')}</p>
        </>
      ) : null}
      {!handSetServer && where === 'here' && !local.modelSetByHost ? (
        <p className="max-w-[68ch] text-sm text-muted">{t('admin.modules.assistant.setup.cleanup')}</p>
      ) : null}
      {error && !error.field ? <Alert tone="error">{error.message}</Alert> : null}
      <div>
        <Button type="submit" disabled={!dirty || save.isPending || (where === 'remote' && !remote)}>
          {t('admin.modules.assistant.setup.save')}
        </Button>
      </div>
    </form>
  )
}
