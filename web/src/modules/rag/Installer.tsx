import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { installerWorking } from '@/api/assistantInstaller'
import { assistantModuleQuery } from '@/api/assistantModule'
import { useViewerScope } from '@/api/viewer'
import { Failure, Progress } from '@/components/admin/InstallProgress'
import { ManagerUnreachable } from '@/components/admin/ManagerUnreachable'
import { UpgradeCommand } from '@/components/admin/UpgradeCommand'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogClose, DialogContent } from '@/components/ui/dialog'
import { useBytes } from '@/lib/bytes'
import { needsUpgrade, useInstallErrorMessage } from '@/lib/installErrors'

import {
  installRagModule,
  type RagInstaller,
  ragInstallCheckQuery,
  type UninstallChoices,
  uninstallRagModule,
} from './api/client'
import { useRagErrorMessage } from './errors'
import { useApplyModule } from './useApplyModule'

/**
 * Installing and uninstalling Sourcebooks with the module manager (ADR-153): what the manager shows,
 * the progress of a running job step by step, why the last one failed, and the buttons.
 */
export function RagInstallerPanel({
  installer,
  missingModel,
}: {
  installer: RagInstaller
  /** The Assistant's model, when Sourcebooks' model server doesn't have it yet (ADR-161). */
  missingModel?: string | undefined
}) {
  const { t } = useTranslation('rag')
  const { t: tc } = useTranslation()
  const scope = useViewerScope()
  const apply = useApplyModule()
  const toMessage = useInstallErrorMessage(useRagErrorMessage())
  const [installing, setInstalling] = useState(false)
  const [removing, setRemoving] = useState(false)
  const install = useMutation({
    mutationFn: installRagModule,
    onMutate: () => ({ scope }),
    onSuccess: (data, _none, context) => {
      apply(context.scope, data)
      setInstalling(false)
    },
  })
  const uninstall = useMutation({
    mutationFn: uninstallRagModule,
    onMutate: () => ({ scope }),
    onSuccess: (data, _choices, context) => {
      apply(context.scope, data)
      setRemoving(false)
    },
  })

  if (!installer.reachable) return <ManagerUnreachable message={t('install.unreachable')} />
  const job = installer.job ?? undefined
  const working = installerWorking(installer)
  const state = installer.state ?? 'notInstalled'
  const progress = { install: t('install.progress.install'), uninstall: t('install.progress.uninstall') }
  const failure = { install: t('install.installFailed'), uninstall: t('install.uninstallFailed') }
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm">
        <span className="font-medium">{tc('admin.modules.install.label')}</span>{' '}
        {tc(`admin.modules.install.state.${state}`)}
      </p>
      {working && job ? <Progress job={job} texts={progress} /> : null}
      {!working && job?.state === 'failed' ? <Failure job={job} texts={failure} /> : null}
      {!working && job?.state === 'failed' && needsUpgrade(job.error?.code) ? <UpgradeCommand /> : null}
      {install.error && !installing ? <Alert tone="error">{toMessage(install.error)}</Alert> : null}
      {!working && state === 'installed' && missingModel ? (
        <Alert>{t('install.modelMissing', { model: missingModel })}</Alert>
      ) : null}
      {!working ? (
        <div className="flex flex-wrap gap-2">
          {state === 'notInstalled' ? (
            <Button variant="primary" onClick={() => setInstalling(true)}>
              {t('install.install')}
            </Button>
          ) : null}
          {state === 'failed' || (state === 'installed' && missingModel) ? (
            <Button onClick={() => install.mutate()} disabled={install.isPending}>
              {tc('admin.modules.install.installAgain')}
            </Button>
          ) : null}
          {state !== 'notInstalled' ? (
            <Button onClick={() => setRemoving(true)}>{tc('admin.modules.install.uninstall')}</Button>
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
        <DialogContent title={t('install.check.title')} description={t('install.intro')}>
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
        <DialogContent title={t('install.remove.title')} description={t('install.remove.description')}>
          <UninstallForm
            libraryOnHost={installer.library?.hostFolder ?? false}
            assistantShares={
              installer.components?.some(
                (part) => part.key === 'ollama' && part.usedBy.includes('assistant'),
              ) ?? false
            }
            onConfirm={(choices) => uninstall.mutate(choices)}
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
  const toMessage = useInstallErrorMessage(useRagErrorMessage())
  const check = useQuery(ragInstallCheckQuery(scope))
  const data = check.data
  return (
    <div className="flex flex-col gap-3">
      {check.isPending ? (
        <p className="text-sm text-muted">{tc('admin.modules.install.check.loading')}</p>
      ) : null}
      {check.error ? (
        <Alert tone="error">
          {tc('admin.modules.install.check.failed')} {toMessage(check.error)}
        </Alert>
      ) : null}
      {data ? (
        <ul className="flex list-disc flex-col gap-1 pl-5 text-sm">
          <li>
            {data.freeBytes == null
              ? tc('admin.modules.install.check.spaceUnknown', { needed: bytes(data.neededBytes) })
              : tc('admin.modules.install.check.space', {
                  needed: bytes(data.neededBytes),
                  free: bytes(data.freeBytes),
                })}
          </li>
          <li>
            {data.gpu ? tc('admin.modules.install.check.gpu') : tc('admin.modules.install.check.noGpu')}
          </li>
          {data.existing.containers ? <li>{t('install.check.existingService')}</li> : null}
          {data.existing.library ? <li>{t('install.check.existingLibrary')}</li> : null}
          {data.existing.models ? <li>{tc('admin.modules.install.check.existingModels')}</li> : null}
        </ul>
      ) : null}
      {data && !data.enoughSpace ? (
        <Alert tone="error">{tc('admin.modules.install.check.notEnoughSpace')}</Alert>
      ) : null}
      {error ? <Alert tone="error">{error}</Alert> : null}
      <div className="flex justify-end gap-2">
        <DialogClose asChild>
          <Button variant="secondary">{tc('common.cancel')}</Button>
        </DialogClose>
        <Button variant="primary" onClick={onConfirm} disabled={pending || !data?.enoughSpace}>
          {tc('admin.modules.install.check.confirm')}
        </Button>
      </div>
    </div>
  )
}

/** What an uninstall deletes besides the service: nothing unless ticked. */
function UninstallForm({
  libraryOnHost,
  assistantShares,
  onConfirm,
  pending,
  error,
}: {
  libraryOnHost: boolean
  /** The Assistant is installed on the same model server, which therefore stays. */
  assistantShares: boolean
  onConfirm: (choices: UninstallChoices) => void
  pending: boolean
  error: string | undefined
}) {
  const { t } = useTranslation('rag')
  const { t: tc } = useTranslation()
  const scope = useViewerScope()
  const assistant = useQuery({ ...assistantModuleQuery(scope), enabled: scope.isDm })
  // With OLLAMA_URL set by hand to this very model server, the manager can't know the Assistant
  // uses it: deleting the models here would break it.
  const assistantUsesIt =
    assistant.data?.local.source === 'env' && assistant.data.local.host?.split(':')[0] === 'ollama'
  const [deleteLibrary, setDeleteLibrary] = useState(false)
  const [deleteModels, setDeleteModels] = useState(false)
  return (
    <div className="flex flex-col gap-3">
      <fieldset className="flex flex-col gap-2">
        <legend className="sr-only">{tc('admin.modules.install.remove.legend')}</legend>
        <label className="flex items-start gap-2 text-sm">
          <input
            type="checkbox"
            className="mt-1"
            checked={deleteLibrary && !libraryOnHost}
            disabled={libraryOnHost}
            onChange={(event) => setDeleteLibrary(event.target.checked)}
          />
          <span>{t('install.remove.deleteLibrary')}</span>
        </label>
        {libraryOnHost ? <p className="text-sm text-muted">{t('install.remove.libraryOnHost')}</p> : null}
        <label className="flex items-start gap-2 text-sm">
          <input
            type="checkbox"
            className="mt-1"
            checked={deleteModels && !assistantUsesIt}
            disabled={assistantUsesIt}
            onChange={(event) => setDeleteModels(event.target.checked)}
          />
          <span>{tc('admin.modules.install.remove.deleteModels')}</span>
        </label>
        {assistantUsesIt ? <p className="text-sm text-muted">{t('install.remove.assistantUsesIt')}</p> : null}
        {assistantShares ? <p className="text-sm text-muted">{t('install.remove.assistantShares')}</p> : null}
      </fieldset>
      {error ? <Alert tone="error">{error}</Alert> : null}
      <div className="flex justify-end gap-2">
        <DialogClose asChild>
          <Button variant="secondary">{tc('common.cancel')}</Button>
        </DialogClose>
        <Button
          variant="primary"
          disabled={pending}
          onClick={() =>
            onConfirm({
              deleteLibrary: deleteLibrary && !libraryOnHost,
              deleteModels: deleteModels && !assistantUsesIt,
            })
          }
        >
          {tc('admin.modules.install.remove.confirm')}
        </Button>
      </div>
    </div>
  )
}
