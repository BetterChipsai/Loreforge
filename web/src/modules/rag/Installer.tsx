import { useMutation, useQuery } from '@tanstack/react-query'
import { Check, Circle, LoaderCircle, Minus, X } from 'lucide-react'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogClose, DialogContent } from '@/components/ui/dialog'
import { useBytes } from '@/lib/bytes'

import {
  ApiRequestError,
  installRagModule,
  installerWorking,
  type RagInstallJob,
  type RagInstaller,
  ragInstallCheckQuery,
  type UninstallChoices,
  uninstallRagModule,
} from './api/client'
import { useRagErrorMessage } from './errors'
import { useApplyModule } from './useApplyModule'

/** The command that starts the module manager (docker-compose.yml, profile `modules`). */
const START_MANAGER = 'docker compose --profile modules up -d --build'

type Step = RagInstallJob['steps'][number]

/** Why starting an install or uninstall failed. */
function useInstallErrorMessage(): (error: unknown) => string {
  const { t } = useTranslation('rag')
  const generic = useRagErrorMessage()
  return (error) => {
    if (error instanceof ApiRequestError) {
      if (error.status === 409 && error.code === 'busy') return t('install.busy')
      if (error.status === 503) return t('install.managerUnavailable')
    }
    return generic(error)
  }
}

/**
 * Installing and uninstalling Sourcebooks with the module manager (ADR-153): what the manager shows,
 * the progress of a running job step by step, why the last one failed, and the buttons.
 */
export function RagInstallerPanel({ installer }: { installer: RagInstaller }) {
  const { t } = useTranslation('rag')
  const scope = useViewerScope()
  const apply = useApplyModule()
  const toMessage = useInstallErrorMessage()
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

  if (!installer.reachable) {
    return (
      <div className="flex flex-col gap-2">
        <Alert>{t('install.unreachable')}</Alert>
        <code className="w-fit rounded-sm bg-bg px-2 py-1 text-sm">{START_MANAGER}</code>
      </div>
    )
  }
  const job = installer.job ?? undefined
  const working = installerWorking(installer)
  const state = installer.state ?? 'notInstalled'
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm">
        <span className="font-medium">{t('install.label')}</span> {t(`install.state.${state}`)}
      </p>
      {working && job ? <Progress job={job} /> : null}
      {!working && job?.state === 'failed' ? <Failure job={job} /> : null}
      {install.error && !installing ? <Alert tone="error">{toMessage(install.error)}</Alert> : null}
      {!working ? (
        <div className="flex flex-wrap gap-2">
          {state === 'notInstalled' ? (
            <Button variant="primary" onClick={() => setInstalling(true)}>
              {t('install.install')}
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
  const toMessage = useInstallErrorMessage()
  const check = useQuery(ragInstallCheckQuery(scope))
  const data = check.data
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
          {data.existing.containers ? <li>{t('install.check.existingService')}</li> : null}
          {data.existing.library ? <li>{t('install.check.existingLibrary')}</li> : null}
          {data.existing.models ? <li>{t('install.check.existingModels')}</li> : null}
        </ul>
      ) : null}
      {data && !data.enoughSpace ? <Alert tone="error">{t('install.check.notEnoughSpace')}</Alert> : null}
      {error ? <Alert tone="error">{error}</Alert> : null}
      <div className="flex justify-end gap-2">
        <DialogClose asChild>
          <Button variant="secondary">{tc('common.cancel')}</Button>
        </DialogClose>
        <Button variant="primary" onClick={onConfirm} disabled={pending || !data?.enoughSpace}>
          {t('install.check.confirm')}
        </Button>
      </div>
    </div>
  )
}

/** What an uninstall deletes besides the service: nothing unless ticked. */
function UninstallForm({
  libraryOnHost,
  onConfirm,
  pending,
  error,
}: {
  libraryOnHost: boolean
  onConfirm: (choices: UninstallChoices) => void
  pending: boolean
  error: string | undefined
}) {
  const { t } = useTranslation('rag')
  const { t: tc } = useTranslation()
  const [deleteLibrary, setDeleteLibrary] = useState(false)
  const [deleteModels, setDeleteModels] = useState(false)
  return (
    <div className="flex flex-col gap-3">
      <fieldset className="flex flex-col gap-2">
        <legend className="sr-only">{t('install.remove.legend')}</legend>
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
            checked={deleteModels}
            onChange={(event) => setDeleteModels(event.target.checked)}
          />
          <span>{t('install.remove.deleteModels')}</span>
        </label>
      </fieldset>
      {error ? <Alert tone="error">{error}</Alert> : null}
      <div className="flex justify-end gap-2">
        <DialogClose asChild>
          <Button variant="secondary">{tc('common.cancel')}</Button>
        </DialogClose>
        <Button
          variant="primary"
          disabled={pending}
          onClick={() => onConfirm({ deleteLibrary: deleteLibrary && !libraryOnHost, deleteModels })}
        >
          {t('install.remove.confirm')}
        </Button>
      </div>
    </div>
  )
}

const STEP_ICONS = {
  pending: Circle,
  running: LoaderCircle,
  done: Check,
  skipped: Minus,
  failed: X,
} as const

/** A running install or uninstall, step by step. */
function Progress({ job }: { job: RagInstallJob }) {
  const { t } = useTranslation('rag')
  return (
    <div className="flex flex-col gap-2">
      <p className="text-sm text-muted">
        {job.action === 'install' ? t('install.progress.install') : t('install.progress.uninstall')}
      </p>
      <ol className="flex flex-col gap-1 text-sm" aria-label={t('install.progress.steps')}>
        {job.steps.map((step, index) => (
          <StepRow key={`${step.name}-${index}`} step={step} />
        ))}
      </ol>
    </div>
  )
}

function StepRow({ step }: { step: Step }) {
  const { t } = useTranslation('rag')
  const Icon = STEP_ICONS[step.state]
  const note = step.note && step.note !== 'other' ? t(`install.notes.${step.note}`) : null
  return (
    <li className="flex items-center gap-2">
      <Icon aria-hidden className={step.state === 'running' ? 'size-4 animate-spin' : 'size-4'} />
      <span className={step.state === 'pending' ? 'text-muted' : undefined}>
        {t(`install.steps.${step.name}`)}
      </span>
      <span className="text-muted">
        {t(`install.stepStates.${step.state}`)}
        {step.state === 'running' && step.percent != null
          ? ` ${t('install.progress.percent', { percent: step.percent })}`
          : null}
        {note ? ` (${note})` : null}
      </span>
    </li>
  )
}

/** Why the last install or uninstall failed, with what Docker printed. */
function Failure({ job }: { job: RagInstallJob }) {
  const { t } = useTranslation('rag')
  const error = job.error ?? undefined
  return (
    <Alert tone="error">
      <div className="flex min-w-0 flex-col gap-1">
        <p>
          {job.action === 'install' ? t('install.installFailed') : t('install.uninstallFailed')}{' '}
          {error ? t(`install.errors.${error.code}`) : null}
        </p>
        {error ? <p>{t('install.failedAt', { step: t(`install.steps.${error.step}`) })}</p> : null}
        {error && error.detail.length > 0 ? (
          <details>
            <summary className="cursor-pointer">{t('install.details')}</summary>
            <pre className="mt-1 max-h-48 overflow-auto text-xs whitespace-pre-wrap">
              {error.detail.join('\n')}
            </pre>
          </details>
        ) : null}
      </div>
    </Alert>
  )
}
