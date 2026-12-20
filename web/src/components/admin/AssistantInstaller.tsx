import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { assistantKeys } from '@/api/assistant'
import {
  assistantInstallCheckQuery,
  assistantInstallerQuery,
  installerWorking,
  useInstallAssistant,
  useUninstallAssistant,
} from '@/api/assistantInstaller'
import type { AssistantLocal, LocalModelOption } from '@/api/assistantModule'
import { ApiRequestError } from '@/api/client'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogClose, DialogContent } from '@/components/ui/dialog'
import { useBytes } from '@/lib/bytes'
import { needsUpgrade, useInstallErrorMessage } from '@/lib/installErrors'

import { Failure, Progress } from './InstallProgress'
import { ManagerUnreachable } from './ManagerUnreachable'
import { UpgradeCommand } from './UpgradeCommand'

/**
 * Installing and removing the Assistant's model server with the module manager (ADR-155), inside
 * the Assistant's card. The model server is shared with Sourcebooks, so the card says who else uses
 * it and an uninstall keeps it while another module needs it. With `OLLAMA_URL` set by the host
 * there is nothing to install: the host's server is used as it is. Installing again over an
 * install downloads a model that is missing (after the default model changed, ADR-159, or the DM
 * picked another, ADR-161) and keeps everything else; once it is there, Loreforge deletes the
 * model it replaced.
 */
export function AssistantInstaller({
  source,
  modelMissing = false,
  model,
  unsaved = false,
  remote = false,
}: {
  source: AssistantLocal['source']
  /** The model server answers without the Assistant's model: installing again downloads it. */
  modelMissing?: boolean
  /** The picked model, from the list; `undefined` for a model the host named. */
  model?: LocalModelOption | undefined
  /** The DM changed the model or the server without saving: an install waits for the save. */
  unsaved?: boolean
  /** The Assistant uses a model server on another computer: nothing to install here. */
  remote?: boolean
}) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useInstallErrorMessage()
  const handSet = source === 'env'
  const query = useQuery({ ...assistantInstallerQuery(scope), enabled: scope.isDm && !handSet })
  const installer = query.data
  const [installing, setInstalling] = useState(false)
  const [removing, setRemoving] = useState(false)

  const install = useInstallAssistant()
  const uninstall = useUninstallAssistant()

  // When a job ends, the Assistant's status and card read again: the row was settled by it.
  const working = installerWorking(installer)
  const wasWorking = useRef(working)
  useEffect(() => {
    if (wasWorking.current && !working) {
      void queryClient.invalidateQueries({ queryKey: assistantKeys.all(scope) })
    }
    wasWorking.current = working
  }, [working, queryClient, scope])

  if (handSet) return <Alert>{t('admin.modules.assistant.installer.handSet')}</Alert>
  if (query.isPending) return null
  // On another computer the Assistant needs nothing installed here; an install that is here
  // already still shows, so it can be removed.
  if (
    remote &&
    (query.error || !installer?.reachable || (installer.state ?? 'notInstalled') === 'notInstalled')
  ) {
    return null
  }

  if (query.error || !installer || !installer.reachable) {
    const unreachable = !query.error || (query.error instanceof ApiRequestError && query.error.status === 503)
    return unreachable ? (
      <ManagerUnreachable message={t('admin.modules.assistant.installer.unreachable')} />
    ) : (
      <Alert>{toMessage(query.error)}</Alert>
    )
  }

  const job = installer.job ?? undefined
  const progress = {
    install: t('admin.modules.assistant.installer.progress.install'),
    uninstall: t('admin.modules.assistant.installer.progress.uninstall'),
  }
  const failure = {
    install: t('admin.modules.assistant.installer.installFailed'),
    uninstall: t('admin.modules.assistant.installer.uninstallFailed'),
  }
  const state = installer.state ?? 'notInstalled'
  const ollama = installer.components?.find((part) => part.key === 'ollama')
  const others = (ollama?.usedBy ?? []).map((key) =>
    key === 'sourcebooks' ? t('admin.modules.assistant.installer.sourcebooks') : key,
  )
  const upgrade =
    (ollama?.present && (ollama.outdated || !ollama.onGateway)) || needsUpgrade(job?.error?.code)
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm">
        <span className="font-medium">{t('admin.modules.install.label')}</span>{' '}
        {t(`admin.modules.install.state.${state}`)}
      </p>
      {others.length > 0 ? (
        <p className="text-sm text-muted">
          {t('admin.modules.assistant.installer.sharedWith', { modules: others.join(', ') })}
        </p>
      ) : null}
      {ollama?.present && !ollama.gpu && state !== 'notInstalled' ? (
        <Alert tone="warning">{t('admin.modules.assistant.installer.gpuMissing')}</Alert>
      ) : null}
      {upgrade ? <UpgradeCommand /> : null}
      {working && job ? <Progress job={job} texts={progress} /> : null}
      {!working && job?.state === 'failed' ? <Failure job={job} texts={failure} /> : null}
      {install.error && !installing ? <Alert tone="error">{toMessage(install.error)}</Alert> : null}
      {!working && unsaved ? (
        <p className="text-sm text-muted">{t('admin.modules.assistant.installer.saveFirst')}</p>
      ) : null}
      {!working ? (
        <div className="flex flex-wrap gap-2">
          {state === 'notInstalled' && !remote ? (
            <Button variant="primary" onClick={() => setInstalling(true)} disabled={unsaved}>
              {t('admin.modules.assistant.installer.install')}
            </Button>
          ) : null}
          {!remote && (state === 'failed' || (state === 'installed' && modelMissing)) ? (
            <Button onClick={() => install.mutate()} disabled={install.isPending || unsaved}>
              {t('admin.modules.install.installAgain')}
            </Button>
          ) : null}
          {state !== 'notInstalled' ? (
            <Button onClick={() => setRemoving(true)}>{t('admin.modules.install.uninstall')}</Button>
          ) : null}
        </div>
      ) : null}
      <Dialog
        open={installing}
        onOpenChange={(open) => {
          setInstalling(open)
          install.reset()
        }}
      >
        <DialogContent
          title={t('admin.modules.assistant.installer.check.title')}
          description={t('admin.modules.assistant.installer.check.intro', {
            model: model?.name ?? t('admin.modules.assistant.installer.check.hostModel'),
          })}
        >
          <InstallCheck
            model={model}
            onConfirm={() => install.mutate(undefined, { onSuccess: () => setInstalling(false) })}
            pending={install.isPending}
            error={install.error ? toMessage(install.error) : undefined}
          />
        </DialogContent>
      </Dialog>
      <Dialog
        open={removing}
        onOpenChange={(open) => {
          setRemoving(open)
          uninstall.reset()
        }}
      >
        <DialogContent
          title={t('admin.modules.assistant.installer.uninstall.title')}
          description={t('admin.modules.assistant.installer.uninstall.body')}
        >
          <UninstallForm
            shared={others.length > 0}
            onConfirm={(deleteModels) =>
              uninstall.mutate({ deleteModels }, { onSuccess: () => setRemoving(false) })
            }
            pending={uninstall.isPending}
            error={uninstall.error ? toMessage(uninstall.error) : undefined}
          />
        </DialogContent>
      </Dialog>
    </div>
  )
}

/** The pre-check before an install: space, GPU and what is there already. */
function InstallCheck({
  model,
  onConfirm,
  pending,
  error,
}: {
  model: LocalModelOption | undefined
  onConfirm: () => void
  pending: boolean
  error: string | undefined
}) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const bytes = useBytes()
  const toMessage = useInstallErrorMessage()
  const check = useQuery(assistantInstallCheckQuery(scope))
  const data = check.data
  const ollama = data?.components?.find((part) => part.key === 'ollama')
  const blocked = Boolean(ollama?.present && (ollama.outdated || !ollama.onGateway))
  return (
    <div className="flex flex-col gap-3">
      {check.isPending ? (
        <p className="text-sm text-muted">{t('admin.modules.install.check.loading')}</p>
      ) : null}
      {check.error ? (
        <Alert tone="error">
          {t('admin.modules.install.check.failed')} {toMessage(check.error)}
        </Alert>
      ) : null}
      {data ? (
        <ul className="flex list-disc flex-col gap-1 pl-5 text-sm">
          <li>
            {data.freeBytes == null
              ? t('admin.modules.install.check.spaceUnknown', { needed: bytes(data.neededBytes) })
              : t('admin.modules.install.check.space', {
                  needed: bytes(data.neededBytes),
                  free: bytes(data.freeBytes),
                })}
          </li>
          {model ? (
            <li>
              {t('admin.modules.assistant.installer.check.model', {
                name: model.name,
                download: bytes(model.downloadBytes),
                memory: bytes(model.memoryBytes),
              })}
            </li>
          ) : null}
          <li>{data.gpu ? t('admin.modules.install.check.gpu') : t('admin.modules.install.check.noGpu')}</li>
          {ollama?.present ? <li>{t('admin.modules.assistant.installer.adopted')}</li> : null}
          {data.existing.models ? <li>{t('admin.modules.install.check.existingModels')}</li> : null}
        </ul>
      ) : null}
      {data && !data.gpu ? (
        <Alert tone="warning">
          {model
            ? t('admin.modules.assistant.installer.cpuWarning', {
                model: model.name,
                memory: bytes(model.memoryBytes),
              })
            : t('admin.modules.assistant.installer.cpuWarningHostModel')}
        </Alert>
      ) : null}
      {data && data.gpu && ollama?.present && !ollama.gpu ? (
        <Alert tone="warning">{t('admin.modules.assistant.installer.gpuMissing')}</Alert>
      ) : null}
      {blocked ? <UpgradeCommand /> : null}
      {data && !data.enoughSpace ? (
        <Alert tone="error">{t('admin.modules.install.check.notEnoughSpace')}</Alert>
      ) : null}
      {error ? <Alert tone="error">{error}</Alert> : null}
      <div className="flex justify-end gap-2">
        <DialogClose asChild>
          <Button variant="secondary">{t('common.cancel')}</Button>
        </DialogClose>
        <Button variant="primary" onClick={onConfirm} disabled={pending || !data?.enoughSpace || blocked}>
          {t('admin.modules.install.check.confirm')}
        </Button>
      </div>
    </div>
  )
}

/** What an uninstall deletes besides the marker: nothing unless ticked, and never what another module uses. */
function UninstallForm({
  shared,
  onConfirm,
  pending,
  error,
}: {
  shared: boolean
  onConfirm: (deleteModels: boolean) => void
  pending: boolean
  error: string | undefined
}) {
  const { t } = useTranslation()
  const [deleteModels, setDeleteModels] = useState(false)
  return (
    <div className="flex flex-col gap-3">
      <fieldset className="flex flex-col gap-2">
        <legend className="sr-only">{t('admin.modules.install.remove.legend')}</legend>
        <label className="flex items-start gap-2 text-sm">
          <input
            type="checkbox"
            className="mt-1"
            checked={deleteModels && !shared}
            disabled={shared}
            onChange={(event) => setDeleteModels(event.target.checked)}
          />
          <span>{t('admin.modules.install.remove.deleteModels')}</span>
        </label>
        {shared ? (
          <p className="text-sm text-muted">{t('admin.modules.assistant.installer.uninstall.modelShared')}</p>
        ) : null}
      </fieldset>
      {error ? <Alert tone="error">{error}</Alert> : null}
      <div className="flex justify-end gap-2">
        <DialogClose asChild>
          <Button variant="secondary">{t('common.cancel')}</Button>
        </DialogClose>
        <Button variant="primary" disabled={pending} onClick={() => onConfirm(deleteModels && !shared)}>
          {t('admin.modules.install.remove.confirm')}
        </Button>
      </div>
    </div>
  )
}
