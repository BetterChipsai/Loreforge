import { useQuery } from '@tanstack/react-query'
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { ApiRequestError } from '@/api/client'
import {
  installerWorking,
  listedInstallerQuery,
  type ModuleCheck,
  type ModuleInstaller,
  type ModuleProblem,
  type UninstallChoices,
  useApplyModuleVersion,
  useCheckModule,
  useModuleChanged,
  useUninstallModule,
} from '@/api/listedModules'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogClose, DialogContent } from '@/components/ui/dialog'
import { useBytes } from '@/lib/bytes'
import { START_MANAGER, useInstallErrorMessage } from '@/lib/installErrors'

import { Failure, Progress } from './InstallProgress'
import { Command, ManagerUnreachable } from './ManagerUnreachable'

/** What the check is for. A repair is an install too: the manager starts the module anew. */
type Purpose = 'install' | 'update'

/** What a module says of itself. Everything left out is worded for any module. */
export interface ModuleTexts {
  /** The manager can't be reached: what can't be done until it can. */
  unreachable?: string
  install?: string
  installIntro?: string
  uninstallBody?: string
  deleteLibrary?: string
  libraryOnHost?: string
  /** The check before an install: the language model it downloads. */
  languageModel?: string | undefined
  /** The check before an install: what running without a GPU means here. */
  noGpu?: string
}

export interface ModuleInstallProps {
  moduleKey: string
  /** As the dialogs' titles name it: "Install {{name}}?". */
  name: string
  texts?: ModuleTexts
  /** The module keeps data or models of its own. The Assistant doesn't: all it has is shared. */
  ownData?: boolean
  /** Its language model isn't downloaded: installing again downloads it. */
  modelMissing?: boolean
  /** Why an install or update has to wait, such as a choice that isn't saved yet. */
  waitFor?: string | undefined
  /** The module isn't needed on this server now: what is installed can only be removed. */
  removeOnly?: boolean
}

/**
 * Installing, updating and uninstalling a module with the module manager (ADR-163), inside the
 * module's card: what the manager shows of it, the progress of a job step by step, and why the last
 * one failed. One panel serves every module, by its key, the Assistant's model server and
 * Sourcebooks among them.
 */
export function ModuleInstallPanel(props: ModuleInstallProps) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const toMessage = useInstallErrorMessage()
  const changed = useModuleChanged(props.moduleKey)
  const query = useQuery({ ...listedInstallerQuery(scope, props.moduleKey), enabled: scope.isDm })
  const installer = query.data

  // A job that ended has settled the module's switch, and what shares the model server with it.
  const working = installerWorking(installer)
  const wasWorking = useRef(working)
  useEffect(() => {
    if (wasWorking.current && !working) changed(scope)
    wasWorking.current = working
  })

  if (query.isPending) return null
  const noManager = query.error instanceof ApiRequestError && query.error.status === 503
  const usable = installer?.reachable && !query.error
  if (props.removeOnly && (!usable || (installer.state ?? 'notInstalled') === 'notInstalled')) return null
  if (usable) return <Installed {...props} installer={installer} />
  return query.error && !noManager ? (
    <Alert tone="error">{toMessage(query.error)}</Alert>
  ) : (
    <ManagerUnreachable message={props.texts?.unreachable ?? t('admin.modules.install.unreachable')} />
  )
}

/** The names of the modules that use the same model server, for a sentence. */
function useModuleNames(): (keys: string[] | undefined) => string {
  const { t, i18n } = useTranslation()
  return (keys = []) => {
    const names = keys.map((key) =>
      key === 'assistant' || key === 'sourcebooks' ? t(`admin.modules.names.${key}`) : key,
    )
    return new Intl.ListFormat(i18n.language, { type: 'conjunction' }).format(names)
  }
}

function Installed({
  moduleKey,
  name,
  texts,
  ownData = true,
  modelMissing = false,
  waitFor,
  removeOnly = false,
  installer,
}: ModuleInstallProps & { installer: ModuleInstaller }) {
  const { t } = useTranslation()
  const toMessage = useInstallErrorMessage()
  const moduleNames = useModuleNames()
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
  const server = installer.components?.find((part) => part.key === 'ollama')
  const sharedWith = moduleNames(server?.usedBy)
  const withoutGpu = state === 'installed' && server?.present === true && !server.gpu
  const unused = state === 'installed' && versions?.inUse === false
  const repair = state === 'failed' || unused || (state === 'installed' && modelMissing)
  const notIsolated = installed && job?.steps.some((step) => step.note === 'networkNotIsolated')
  const canInstall = !problem && !removeOnly

  const open = (next: Purpose) => {
    setPurpose(next)
    apply.reset()
    setChecking(true)
    check.mutate()
  }
  const waiting = waitFor !== undefined
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm">
        <span className="font-medium">{t('admin.modules.install.label')}</span>{' '}
        {t(`admin.modules.install.state.${state}`)}
      </p>
      {versions?.trial ? <p className="text-sm text-muted">{t('admin.modules.install.trial')}</p> : null}
      {!working && installed && versions?.installedVersion ? (
        <p className="text-sm text-muted">
          {t('admin.modules.install.versionInstalled', { version: versions.installedVersion })}{' '}
          {versions.updateAvailable
            ? // Only its model server can have changed: then the module's own version is the same.
              versions.listedVersion && versions.listedVersion !== versions.installedVersion
              ? t('admin.modules.install.versionAvailable', { version: versions.listedVersion })
              : t('admin.modules.install.updateAvailable')
            : null}
        </p>
      ) : null}
      {installed && sharedWith ? (
        <p className="text-sm text-muted">{t('admin.modules.install.sharedWith', { modules: sharedWith })}</p>
      ) : null}
      {working && job ? <Progress job={job} /> : null}
      {!working && job?.state === 'failed' ? <Failure job={job} /> : null}
      {!working && notIsolated ? (
        <Alert tone="warning">{t('admin.modules.install.notIsolated')}</Alert>
      ) : null}
      {!working && unused && !removeOnly ? <Alert>{t('admin.modules.install.notInUse')}</Alert> : null}
      {!working && withoutGpu && !removeOnly ? (
        <p className="text-sm text-muted">{t('admin.modules.install.gpuMissing')}</p>
      ) : null}
      {!working && problem && !removeOnly ? <Problem problem={problem} /> : null}
      {!working && canInstall && waiting ? <p className="text-sm text-muted">{waitFor}</p> : null}
      {!working ? (
        <div className="flex flex-wrap gap-2">
          {!installed && canInstall ? (
            <Button variant="primary" onClick={() => open('install')} disabled={waiting}>
              {texts?.install ?? t('admin.modules.install.install')}
            </Button>
          ) : null}
          {installed && !repair && canInstall && versions?.updateAvailable ? (
            <Button variant="primary" onClick={() => open('update')} disabled={waiting}>
              {t('admin.modules.install.update')}
            </Button>
          ) : null}
          {installed && !repair && !removeOnly && !versions?.updateAvailable && versions?.listOutdated ? (
            <Button onClick={() => open('update')}>{t('admin.modules.install.checkNewer')}</Button>
          ) : null}
          {(repair || withoutGpu) && canInstall ? (
            <Button onClick={() => open('install')} disabled={waiting}>
              {t('admin.modules.install.installAgain')}
            </Button>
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
              ? t('admin.modules.install.check.updateTitle', { name })
              : t('admin.modules.install.check.installTitle', { name })
          }
          description={
            purpose === 'update'
              ? t('admin.modules.install.check.updateIntro')
              : (texts?.installIntro ?? t('admin.modules.install.check.installIntro'))
          }
        >
          <CheckResult
            purpose={purpose}
            texts={texts}
            installedVersion={versions?.installedVersion ?? undefined}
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
          title={t('admin.modules.install.remove.title', { name })}
          description={texts?.uninstallBody ?? t('admin.modules.install.remove.body')}
        >
          <UninstallForm
            installer={installer}
            texts={texts}
            ownData={ownData}
            sharedWith={sharedWith}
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
      <Alert>{t(`admin.modules.install.problems.${problem}`)}</Alert>
      {problem === 'managerTooOld' ? (
        <>
          <p className="text-sm text-muted">{t('admin.modules.install.updateCommand')}</p>
          <Command text={START_MANAGER} />
        </>
      ) : null}
    </div>
  )
}

/** What an install or update brings and needs, or why it can't be. */
function CheckResult({
  purpose,
  texts,
  installedVersion,
  result,
  checking,
  checkError,
  onConfirm,
  pending,
  error,
}: {
  purpose: Purpose
  texts: ModuleTexts | undefined
  installedVersion: string | undefined
  result: ModuleCheck | undefined
  checking: boolean
  checkError: string | undefined
  onConfirm: () => void
  pending: boolean
  error: string | undefined
}) {
  const { t } = useTranslation()
  const bytes = useBytes()
  const moduleNames = useModuleNames()
  const problem = result?.problem ?? undefined
  const needs = result?.needs ?? undefined
  const newest = Boolean(result && !problem && purpose === 'update' && !result.updateAvailable)
  const offered = needs !== undefined && !problem && !newest
  const server = needs?.components?.find((part) => part.key === 'ollama')
  const sharedWith = moduleNames(server?.usedBy)
  return (
    <div className="flex flex-col gap-3">
      <div role="status" className="flex flex-col gap-3 empty:hidden">
        {checking ? <p className="text-sm text-muted">{t('admin.modules.install.check.loading')}</p> : null}
        {newest ? (
          <p className="text-sm">
            {result?.version
              ? t('admin.modules.install.check.newest', { version: result.version })
              : t('admin.modules.install.check.newestUnknown')}
          </p>
        ) : null}
        {offered ? (
          <ul className="flex list-disc flex-col gap-1 pl-5 text-sm">
            {result?.version ? (
              <li>
                {purpose === 'update' && result.version === installedVersion
                  ? t('admin.modules.install.check.sameVersion', { version: result.version })
                  : t('admin.modules.install.check.version', { version: result.version })}
              </li>
            ) : null}
            <li>
              {needs.freeBytes == null
                ? t('admin.modules.install.check.spaceUnknown', { needed: bytes(needs.neededBytes) })
                : t('admin.modules.install.check.space', {
                    needed: bytes(needs.neededBytes),
                    free: bytes(needs.freeBytes),
                  })}
            </li>
            {purpose === 'install' && texts?.languageModel ? <li>{texts.languageModel}</li> : null}
            <li>
              {server
                ? t(`admin.modules.install.check.${needs.gpu ? 'gpuChat' : 'noGpuChat'}`)
                : t(`admin.modules.install.check.${needs.gpu ? 'gpu' : 'noGpu'}`)}
            </li>
            {sharedWith ? (
              <li>{t('admin.modules.install.check.sharedWith', { modules: sharedWith })}</li>
            ) : null}
            {purpose === 'install' && needs.existing.library ? (
              <li>{t('admin.modules.install.check.existingLibrary')}</li>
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
      {offered && purpose === 'install' && !needs.gpu && texts?.noGpu ? (
        <Alert tone="warning">{texts.noGpu}</Alert>
      ) : null}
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
              ? t('admin.modules.install.check.update')
              : t('admin.modules.install.check.confirm')}
          </Button>
        ) : null}
      </div>
    </div>
  )
}

/**
 * What an uninstall deletes besides the module: nothing unless ticked, never a folder of the host's,
 * and never what another module uses.
 */
function UninstallForm({
  installer,
  texts,
  ownData,
  sharedWith,
  onConfirm,
  pending,
  error,
}: {
  installer: ModuleInstaller
  texts: ModuleTexts | undefined
  ownData: boolean
  /** The modules that keep the model server and its language model here. */
  sharedWith: string
  onConfirm: (choices: UninstallChoices) => void
  pending: boolean
  error: string | undefined
}) {
  const { t } = useTranslation()
  const [library, setLibrary] = useState(false)
  const [models, setModels] = useState(false)
  const libraryOnHost = installer.library?.hostFolder ?? false
  const modelsOnHost = installer.models?.hostFolder ?? false
  const modelsStay = modelsOnHost || (!ownData && sharedWith !== '')
  return (
    <div className="flex flex-col gap-3">
      <fieldset className="flex flex-col gap-2">
        <legend className="sr-only">{t('admin.modules.install.remove.legend')}</legend>
        {ownData ? (
          <label className="flex items-start gap-2 text-sm">
            <input
              type="checkbox"
              className="mt-1"
              checked={library && !libraryOnHost}
              disabled={libraryOnHost}
              onChange={(event) => setLibrary(event.target.checked)}
            />
            <span>{texts?.deleteLibrary ?? t('admin.modules.install.remove.deleteLibrary')}</span>
          </label>
        ) : null}
        {ownData && libraryOnHost ? (
          <p className="text-sm text-muted">
            {texts?.libraryOnHost ?? t('admin.modules.install.remove.libraryOnHost')}
          </p>
        ) : null}
        <label className="flex items-start gap-2 text-sm">
          <input
            type="checkbox"
            className="mt-1"
            checked={models && !modelsStay}
            disabled={modelsStay}
            onChange={(event) => setModels(event.target.checked)}
          />
          <span>{t('admin.modules.install.remove.deleteModels')}</span>
        </label>
        {modelsOnHost ? (
          <p className="text-sm text-muted">{t('admin.modules.install.remove.modelsOnHost')}</p>
        ) : null}
        {sharedWith ? (
          <p className="text-sm text-muted">
            {t('admin.modules.install.remove.shared', { modules: sharedWith })}
          </p>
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
              deleteModels: models && !modelsStay,
            })
          }
        >
          {t('admin.modules.install.remove.confirm')}
        </Button>
      </div>
    </div>
  )
}
