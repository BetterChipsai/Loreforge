import { useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { installerWorking, type ModuleInstaller } from '@/api/assistantInstaller'
import { ApiRequestError } from '@/api/client'
import {
  listedInstallerQuery,
  type ModuleCheck,
  type ModuleProblem,
  type UninstallChoices,
  useApplyModuleVersion,
  useCheckModule,
  useUninstallModule,
} from '@/api/listedModules'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogClose, DialogContent } from '@/components/ui/dialog'
import { useBytes } from '@/lib/bytes'
import { START_MANAGER, useInstallErrorMessage } from '@/lib/installErrors'

import { Failure, type JobWords, Progress } from './InstallProgress'
import { Command, ManagerUnreachable } from './ManagerUnreachable'
import { ModuleCard } from './ModuleCard'

/** What the check is for. A repair is an install too: the manager starts the module anew. */
type Purpose = 'install' | 'update'

/** The shared steps are worded for the model server; these are about the module itself. */
function useJobWords(): JobWords {
  const { t } = useTranslation()
  return {
    step: (name, action) => {
      switch (name) {
        case 'models':
          return action === 'uninstall'
            ? t('admin.modules.listed.removeModels')
            : t('admin.modules.listed.steps.models')
        case 'pull':
        case 'create':
        case 'start':
        case 'stop':
        case 'library':
        case 'images':
          return t(`admin.modules.listed.steps.${name}`)
        default:
          return undefined
      }
    },
    error: (code) => {
      switch (code) {
        case 'pullFailed':
        case 'modelsFailed':
        case 'startFailed':
        case 'removeFailed':
          return t(`admin.modules.listed.errors.${code}`)
        default:
          return undefined
      }
    },
  }
}

/**
 * A module that comes with the releases, on Admin → Modules (ADR-163): what the module manager
 * shows of it, and Install, Update and Uninstall. One card serves them all, by the module's key.
 */
export function ListedModuleCard({ moduleKey, name }: { moduleKey: string; name: string }) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const toMessage = useInstallErrorMessage()
  const query = useQuery({ ...listedInstallerQuery(scope, moduleKey), enabled: scope.isDm })
  const installer = query.data

  if (query.isPending) return null
  const noManager = query.error instanceof ApiRequestError && query.error.status === 503
  return (
    <ModuleCard title={name}>
      {query.error && !noManager ? <Alert tone="error">{toMessage(query.error)}</Alert> : null}
      {noManager || (installer && !installer.reachable && !query.error) ? (
        <ManagerUnreachable message={t('admin.modules.listed.unreachable')} />
      ) : null}
      {installer?.reachable && !query.error ? (
        <Installed moduleKey={moduleKey} name={name} installer={installer} />
      ) : null}
    </ModuleCard>
  )
}

function Installed({
  moduleKey,
  name,
  installer,
}: {
  moduleKey: string
  name: string
  installer: ModuleInstaller
}) {
  const { t } = useTranslation()
  const toMessage = useInstallErrorMessage()
  const words = useJobWords()
  const [purpose, setPurpose] = useState<Purpose>('install')
  const [checking, setChecking] = useState(false)
  const [removing, setRemoving] = useState(false)
  const check = useCheckModule(moduleKey)
  const apply = useApplyModuleVersion(moduleKey)
  const uninstall = useUninstallModule(moduleKey)

  const state = installer.state ?? 'notInstalled'
  const versions = installer.listed ?? undefined
  const problem = versions?.problem ?? undefined
  const job = installer.job ?? undefined
  const working = installerWorking(installer)
  const installed = state !== 'notInstalled'
  const repair = state === 'failed' || (state === 'installed' && versions?.inUse === false)
  const notIsolated = installed && job?.steps.some((step) => step.note === 'networkNotIsolated')

  const open = (next: Purpose) => {
    setPurpose(next)
    apply.reset()
    setChecking(true)
    check.mutate()
  }
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm">
        <span className="font-medium">{t('admin.modules.install.label')}</span>{' '}
        {t(`admin.modules.install.state.${state}`)}
      </p>
      {versions?.trial ? <p className="text-sm text-muted">{t('admin.modules.listed.trial')}</p> : null}
      {!working && installed && versions?.installedVersion ? (
        <p className="text-sm text-muted">
          {t('admin.modules.listed.versionInstalled', { version: versions.installedVersion })}{' '}
          {versions.updateAvailable && versions.listedVersion
            ? t('admin.modules.listed.versionAvailable', { version: versions.listedVersion })
            : null}
        </p>
      ) : null}
      {working && job ? (
        <Progress
          job={job}
          words={words}
          texts={{
            install: t('admin.modules.listed.progress.install'),
            update: t('admin.modules.listed.progress.update'),
            uninstall: t('admin.modules.listed.progress.uninstall'),
          }}
        />
      ) : null}
      {!working && job?.state === 'failed' ? (
        <Failure
          job={job}
          words={words}
          texts={{
            install: t('admin.modules.listed.failed.install'),
            update: t('admin.modules.listed.failed.update'),
            uninstall: t('admin.modules.listed.failed.uninstall'),
          }}
        />
      ) : null}
      {!working && notIsolated ? <Alert tone="warning">{t('admin.modules.listed.notIsolated')}</Alert> : null}
      {!working && state === 'installed' && versions?.inUse === false ? (
        <Alert>{t('admin.modules.listed.notInUse')}</Alert>
      ) : null}
      {!working && problem ? <Problem problem={problem} /> : null}
      {!working ? (
        <div className="flex flex-wrap gap-2">
          {!installed && !problem ? (
            <Button variant="primary" onClick={() => open('install')}>
              {t('admin.modules.listed.install')}
            </Button>
          ) : null}
          {installed && !repair && !problem && versions?.updateAvailable ? (
            <Button variant="primary" onClick={() => open('update')}>
              {t('admin.modules.listed.update')}
            </Button>
          ) : null}
          {installed && !repair && !versions?.updateAvailable && versions?.listOutdated ? (
            <Button onClick={() => open('update')}>{t('admin.modules.listed.checkNewer')}</Button>
          ) : null}
          {repair && !problem ? (
            <Button onClick={() => open('install')}>{t('admin.modules.install.installAgain')}</Button>
          ) : null}
          {installed ? (
            <Button
              onClick={() => {
                uninstall.reset()
                setRemoving(true)
              }}
            >
              {t('admin.modules.install.uninstall')}
            </Button>
          ) : null}
        </div>
      ) : null}
      <Dialog open={checking} onOpenChange={setChecking}>
        <DialogContent
          title={
            purpose === 'update'
              ? t('admin.modules.listed.check.updateTitle', { name })
              : t('admin.modules.listed.check.installTitle', { name })
          }
          description={
            purpose === 'update'
              ? t('admin.modules.listed.check.updateIntro')
              : t('admin.modules.listed.check.installIntro')
          }
        >
          <CheckResult
            purpose={purpose}
            result={check.data}
            checking={check.isPending}
            checkError={check.error ? toMessage(check.error) : undefined}
            onConfirm={() => apply.mutate(purpose, { onSuccess: () => setChecking(false) })}
            pending={apply.isPending}
            error={apply.error ? toMessage(apply.error) : undefined}
          />
        </DialogContent>
      </Dialog>
      <Dialog open={removing} onOpenChange={setRemoving}>
        <DialogContent
          title={t('admin.modules.listed.uninstall.title', { name })}
          description={t('admin.modules.listed.uninstall.body')}
        >
          <UninstallForm
            installer={installer}
            onConfirm={(choices) => uninstall.mutate(choices, { onSuccess: () => setRemoving(false) })}
            pending={uninstall.isPending}
            error={uninstall.error ? toMessage(uninstall.error) : undefined}
          />
        </DialogContent>
      </Dialog>
    </div>
  )
}

/** Why the module can't be installed or updated here, and the command that helps, if one does. */
function Problem({ problem }: { problem: ModuleProblem }) {
  const { t } = useTranslation()
  return (
    <div className="flex flex-col gap-2">
      <Alert>{t(`admin.modules.listed.problems.${problem}`)}</Alert>
      {problem === 'managerTooOld' ? (
        <>
          <p className="text-sm text-muted">{t('admin.modules.listed.updateCommand')}</p>
          <Command text={START_MANAGER} />
        </>
      ) : null}
    </div>
  )
}

/** What an install or update brings and needs, or why it can't be. */
function CheckResult({
  purpose,
  result,
  checking,
  checkError,
  onConfirm,
  pending,
  error,
}: {
  purpose: Purpose
  result: ModuleCheck | undefined
  checking: boolean
  checkError: string | undefined
  onConfirm: () => void
  pending: boolean
  error: string | undefined
}) {
  const { t } = useTranslation()
  const bytes = useBytes()
  const problem = result?.problem ?? undefined
  const needs = result?.needs ?? undefined
  const newest = Boolean(result && !problem && purpose === 'update' && !result.updateAvailable)
  const offered = needs !== undefined && !problem && !newest
  return (
    <div className="flex flex-col gap-3">
      <div role="status" className="flex flex-col gap-3 empty:hidden">
        {checking ? <p className="text-sm text-muted">{t('admin.modules.install.check.loading')}</p> : null}
        {newest ? (
          <p className="text-sm">
            {result?.version
              ? t('admin.modules.listed.check.newest', { version: result.version })
              : t('admin.modules.listed.check.newestUnknown')}
          </p>
        ) : null}
        {offered ? (
          <ul className="flex list-disc flex-col gap-1 pl-5 text-sm">
            {result?.version ? (
              <li>{t('admin.modules.listed.check.version', { version: result.version })}</li>
            ) : null}
            <li>
              {needs.freeBytes == null
                ? t('admin.modules.install.check.spaceUnknown', { needed: bytes(needs.neededBytes) })
                : t('admin.modules.install.check.space', {
                    needed: bytes(needs.neededBytes),
                    free: bytes(needs.freeBytes),
                  })}
            </li>
            <li>{needs.gpu ? t('admin.modules.listed.check.gpu') : t('admin.modules.listed.check.noGpu')}</li>
            {purpose === 'install' && needs.existing.library ? (
              <li>{t('admin.modules.listed.check.existingLibrary')}</li>
            ) : null}
            {purpose === 'install' && needs.existing.models ? (
              <li>{t('admin.modules.install.check.existingModels')}</li>
            ) : null}
          </ul>
        ) : null}
      </div>
      {checkError ? (
        <Alert tone="error">
          {t('admin.modules.install.check.failed')} {checkError}
        </Alert>
      ) : null}
      {problem ? <Problem problem={problem} /> : null}
      {offered && !needs.enoughSpace ? (
        <Alert tone="error">{t('admin.modules.install.check.notEnoughSpace')}</Alert>
      ) : null}
      {error ? <Alert tone="error">{error}</Alert> : null}
      <div className="flex justify-end gap-2">
        <DialogClose asChild>
          <Button variant="secondary">{offered || checking ? t('common.cancel') : t('common.close')}</Button>
        </DialogClose>
        {offered || checking ? (
          <Button variant="primary" onClick={onConfirm} disabled={pending || checking || !needs?.enoughSpace}>
            {purpose === 'update'
              ? t('admin.modules.listed.check.update')
              : t('admin.modules.install.check.confirm')}
          </Button>
        ) : null}
      </div>
    </div>
  )
}

/** What an uninstall deletes besides the module: nothing unless ticked, and never a folder of the host's. */
function UninstallForm({
  installer,
  onConfirm,
  pending,
  error,
}: {
  installer: ModuleInstaller
  onConfirm: (choices: UninstallChoices) => void
  pending: boolean
  error: string | undefined
}) {
  const { t } = useTranslation()
  const [library, setLibrary] = useState(false)
  const [models, setModels] = useState(false)
  const libraryOnHost = installer.library?.hostFolder ?? false
  const modelsOnHost = installer.models?.hostFolder ?? false
  return (
    <div className="flex flex-col gap-3">
      <fieldset className="flex flex-col gap-2">
        <legend className="sr-only">{t('admin.modules.install.remove.legend')}</legend>
        <label className="flex items-start gap-2 text-sm">
          <input
            type="checkbox"
            className="mt-1"
            checked={library && !libraryOnHost}
            disabled={libraryOnHost}
            onChange={(event) => setLibrary(event.target.checked)}
          />
          <span>{t('admin.modules.listed.uninstall.deleteLibrary')}</span>
        </label>
        {libraryOnHost ? (
          <p className="text-sm text-muted">{t('admin.modules.listed.uninstall.hostFolder')}</p>
        ) : null}
        <label className="flex items-start gap-2 text-sm">
          <input
            type="checkbox"
            className="mt-1"
            checked={models && !modelsOnHost}
            disabled={modelsOnHost}
            onChange={(event) => setModels(event.target.checked)}
          />
          <span>{t('admin.modules.install.remove.deleteModels')}</span>
        </label>
        {modelsOnHost ? (
          <p className="text-sm text-muted">{t('admin.modules.listed.uninstall.modelsHostFolder')}</p>
        ) : null}
      </fieldset>
      {error ? <Alert tone="error">{error}</Alert> : null}
      <div className="flex justify-end gap-2">
        <DialogClose asChild>
          <Button variant="secondary">{t('common.cancel')}</Button>
        </DialogClose>
        <Button
          variant="primary"
          disabled={pending}
          onClick={() =>
            onConfirm({
              deleteLibrary: library && !libraryOnHost,
              deleteModels: models && !modelsOnHost,
            })
          }
        >
          {t('admin.modules.install.remove.confirm')}
        </Button>
      </div>
    </div>
  )
}
