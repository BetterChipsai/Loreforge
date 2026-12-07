import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { assistantKeys } from '@/api/assistant'
import type { AssistantLocal } from '@/api/assistantModule'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogClose, DialogContent } from '@/components/ui/dialog'
import { useBytes } from '@/lib/bytes'

import {
  ApiRequestError,
  assistantInstallCheckQuery,
  assistantInstallerQuery,
  installAssistant,
  installerWorking,
  type RagInstaller,
  ragKeys,
  uninstallAssistant,
} from './api/client'
import { START_MANAGER, useInstallErrorMessage } from './errors'
import { Failure, Progress } from './InstallProgress'

/**
 * The one command an owner runs by hand to move an existing Sourcebooks install onto the shared model
 * server (ADR-155). It names the services and keeps `--no-deps`, so compose never recreates the
 * Sourcebooks service, whose token the module manager keeps. `xtask` checks that every copy of it
 * has both.
 */
const UPGRADE = 'up -d --build --no-deps module-manager rag-ollama loreforge'
const UPGRADE_COMMAND = `docker compose --profile rag --profile modules ${UPGRADE}`
const UPGRADE_COMMAND_GPU = `docker compose -f docker-compose.yml -f modules/dnd-rag/compose.gpu.yml --profile rag --profile modules ${UPGRADE}`

/**
 * Installing and removing the Assistant's model server with the module manager (ADR-155), inside
 * the Assistant's card. The model server is shared with Sourcebooks, so the card says who else uses
 * it and an uninstall keeps it while another module needs it. With `OLLAMA_URL` set by the host
 * there is nothing to install: the host's server is used as it is.
 */
export default function AssistantInstaller({ source }: { source: AssistantLocal['source'] }) {
  const { t } = useTranslation('rag')
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useInstallErrorMessage()
  const handSet = source === 'env'
  const query = useQuery({ ...assistantInstallerQuery(scope), enabled: scope.isDm && !handSet })
  const installer = query.data
  const [installing, setInstalling] = useState(false)
  const [removing, setRemoving] = useState(false)

  // Replies from a job that started are kept under the scope their request was sent as.
  const apply = (sentAs: typeof scope, data: RagInstaller) => {
    queryClient.setQueryData(ragKeys.assistantInstaller(sentAs), data)
    void queryClient.invalidateQueries({
      queryKey: ragKeys.all(sentAs),
      predicate: (entry) => entry.queryKey[3] !== 'assistant' || entry.queryKey[4] !== 'installer',
    })
    void queryClient.invalidateQueries({ queryKey: assistantKeys.all(sentAs) })
  }
  const install = useMutation({
    mutationFn: installAssistant,
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (data, _none, context) => {
      apply(context?.sentAs ?? scope, data)
      setInstalling(false)
    },
  })
  const uninstall = useMutation({
    mutationFn: uninstallAssistant,
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (data, _choices, context) => {
      apply(context?.sentAs ?? scope, data)
      setRemoving(false)
    },
  })

  // When a job ends, the Assistant's status and card read again: the row was settled by it.
  const working = installerWorking(installer)
  const wasWorking = useRef(working)
  useEffect(() => {
    if (wasWorking.current && !working) {
      void queryClient.invalidateQueries({ queryKey: assistantKeys.all(scope) })
    }
    wasWorking.current = working
  }, [working, queryClient, scope])

  if (handSet) return <Alert>{t('assistant.handSet')}</Alert>
  if (query.isPending) return null

  if (query.error || !installer || !installer.reachable) {
    const unreachable = !query.error || (query.error instanceof ApiRequestError && query.error.status === 503)
    return (
      <div className="flex flex-col gap-2">
        <Alert>{unreachable ? t('assistant.unreachable') : toMessage(query.error)}</Alert>
        {unreachable ? (
          <code className="w-fit max-w-full rounded-sm bg-bg px-2 py-1 text-sm break-all">
            {START_MANAGER}
          </code>
        ) : null}
      </div>
    )
  }

  const job = installer.job ?? undefined
  const state = installer.state ?? 'notInstalled'
  const ollama = installer.components?.find((part) => part.key === 'ollama')
  const others = (ollama?.usedBy ?? []).map((key) => (key === 'sourcebooks' ? t('name') : key))
  const needsUpgrade =
    (ollama?.present && (ollama.outdated || !ollama.onGateway)) ||
    job?.error?.code === 'ollamaOutdated' ||
    job?.error?.code === 'ollamaNetwork'
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm">
        <span className="font-medium">{t('install.label')}</span> {t(`install.state.${state}`)}
      </p>
      {others.length > 0 ? (
        <p className="text-sm text-muted">{t('assistant.sharedWith', { modules: others.join(', ') })}</p>
      ) : null}
      {ollama?.present && !ollama.gpu && state !== 'notInstalled' ? (
        <Alert tone="warning">{t('assistant.gpuMissing')}</Alert>
      ) : null}
      {needsUpgrade ? <UpgradeCommand /> : null}
      {working && job ? <Progress job={job} subject="assistant" /> : null}
      {!working && job?.state === 'failed' ? <Failure job={job} subject="assistant" /> : null}
      {install.error && !installing ? <Alert tone="error">{toMessage(install.error)}</Alert> : null}
      {!working ? (
        <div className="flex flex-wrap gap-2">
          {state === 'notInstalled' ? (
            <Button variant="primary" onClick={() => setInstalling(true)}>
              {t('assistant.install')}
            </Button>
          ) : null}
          {state === 'failed' ? (
            <Button onClick={() => install.mutate()} disabled={install.isPending}>
              {t('install.installAgain')}
            </Button>
          ) : null}
          {state !== 'notInstalled' ? (
            <Button onClick={() => setRemoving(true)}>{t('install.uninstall')}</Button>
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
        <DialogContent title={t('assistant.check.title')} description={t('assistant.check.intro')}>
          <InstallCheck
            onConfirm={() => install.mutate()}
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
        <DialogContent title={t('assistant.uninstall.title')} description={t('assistant.uninstall.body')}>
          <UninstallForm
            shared={others.length > 0}
            onConfirm={(deleteModels) => uninstall.mutate({ deleteModels })}
            pending={uninstall.isPending}
            error={uninstall.error ? toMessage(uninstall.error) : undefined}
          />
        </DialogContent>
      </Dialog>
    </div>
  )
}

/** The one command the host runs once, when the model server is too old or off the Assistant's network. */
function UpgradeCommand() {
  const { t } = useTranslation('rag')
  return (
    <Alert tone="warning">
      <div className="flex min-w-0 flex-col gap-2">
        <p>{t('install.outdated.body')}</p>
        <code className="block max-w-full rounded-sm bg-bg px-2 py-1 text-sm break-all">
          {UPGRADE_COMMAND}
        </code>
        <p>{t('install.outdated.gpu')}</p>
        <code className="block max-w-full rounded-sm bg-bg px-2 py-1 text-sm break-all">
          {UPGRADE_COMMAND_GPU}
        </code>
      </div>
    </Alert>
  )
}

/** The pre-check before an install: space, GPU and what is there already. */
function InstallCheck({
  onConfirm,
  pending,
  error,
}: {
  onConfirm: () => void
  pending: boolean
  error: string | undefined
}) {
  const { t } = useTranslation('rag')
  const { t: tc } = useTranslation()
  const scope = useViewerScope()
  const bytes = useBytes()
  const toMessage = useInstallErrorMessage()
  const check = useQuery(assistantInstallCheckQuery(scope))
  const data = check.data
  const ollama = data?.components?.find((part) => part.key === 'ollama')
  const blocked = Boolean(ollama?.present && (ollama.outdated || !ollama.onGateway))
  return (
    <div className="flex flex-col gap-3">
      {check.isPending ? <p className="text-sm text-muted">{t('install.check.loading')}</p> : null}
      {check.error ? (
        <Alert tone="error">
          {t('install.check.failed')} {toMessage(check.error)}
        </Alert>
      ) : null}
      {data ? (
        <ul className="flex list-disc flex-col gap-1 pl-5 text-sm">
          <li>
            {data.freeBytes == null
              ? t('install.check.spaceUnknown', { needed: bytes(data.neededBytes) })
              : t('install.check.space', { needed: bytes(data.neededBytes), free: bytes(data.freeBytes) })}
          </li>
          <li>{data.gpu ? t('install.check.gpu') : t('install.check.noGpu')}</li>
          {ollama?.present ? <li>{t('assistant.adopted')}</li> : null}
          {data.existing.models ? <li>{t('install.check.existingModels')}</li> : null}
        </ul>
      ) : null}
      {data && !data.gpu ? <Alert tone="warning">{t('assistant.cpuWarning')}</Alert> : null}
      {data && data.gpu && ollama?.present && !ollama.gpu ? (
        <Alert tone="warning">{t('assistant.gpuMissing')}</Alert>
      ) : null}
      {blocked ? <UpgradeCommand /> : null}
      {data && !data.enoughSpace ? <Alert tone="error">{t('install.check.notEnoughSpace')}</Alert> : null}
      {error ? <Alert tone="error">{error}</Alert> : null}
      <div className="flex justify-end gap-2">
        <DialogClose asChild>
          <Button variant="secondary">{tc('common.cancel')}</Button>
        </DialogClose>
        <Button variant="primary" onClick={onConfirm} disabled={pending || !data?.enoughSpace || blocked}>
          {t('install.check.confirm')}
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
  const { t } = useTranslation('rag')
  const { t: tc } = useTranslation()
  const [deleteModels, setDeleteModels] = useState(false)
  return (
    <div className="flex flex-col gap-3">
      <fieldset className="flex flex-col gap-2">
        <legend className="sr-only">{t('install.remove.legend')}</legend>
        <label className="flex items-start gap-2 text-sm">
          <input
            type="checkbox"
            className="mt-1"
            checked={deleteModels && !shared}
            disabled={shared}
            onChange={(event) => setDeleteModels(event.target.checked)}
          />
          <span>{t('assistant.uninstall.deleteModels')}</span>
        </label>
        {shared ? <p className="text-sm text-muted">{t('assistant.uninstall.modelShared')}</p> : null}
      </fieldset>
      {error ? <Alert tone="error">{error}</Alert> : null}
      <div className="flex justify-end gap-2">
        <DialogClose asChild>
          <Button variant="secondary">{tc('common.cancel')}</Button>
        </DialogClose>
        <Button variant="primary" disabled={pending} onClick={() => onConfirm(deleteModels && !shared)}>
          {t('install.remove.confirm')}
        </Button>
      </div>
    </div>
  )
}
