import { Check, Circle, LoaderCircle, Minus, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import type { ModuleInstallJob } from '@/api/assistantInstaller'
import { Alert } from '@/components/ui/alert'

type Step = ModuleInstallJob['steps'][number]

/** The words around a job's steps, by what it does: they belong to the module, the steps do not. */
export interface ActionTexts {
  install: string
  uninstall: string
}

const STEP_ICONS = {
  pending: Circle,
  running: LoaderCircle,
  done: Check,
  skipped: Minus,
  failed: X,
} as const

/** A running install or uninstall, step by step. `texts` say which module it is. */
export function Progress({ job, texts }: { job: ModuleInstallJob; texts: ActionTexts }) {
  const { t } = useTranslation()
  return (
    <div className="flex flex-col gap-2">
      <p className="text-sm text-muted">{job.action === 'install' ? texts.install : texts.uninstall}</p>
      <ol className="flex flex-col gap-1 text-sm" aria-label={t('admin.modules.install.progress.steps')}>
        {job.steps.map((step, index) => (
          <StepRow key={`${step.name}-${index}`} step={step} />
        ))}
      </ol>
    </div>
  )
}

function StepRow({ step }: { step: Step }) {
  const { t } = useTranslation()
  const Icon = STEP_ICONS[step.state]
  const note = step.note && step.note !== 'other' ? t(`admin.modules.install.notes.${step.note}`) : null
  return (
    <li className="flex items-center gap-2">
      <Icon aria-hidden className={step.state === 'running' ? 'size-4 animate-spin' : 'size-4'} />
      <span className={step.state === 'pending' ? 'text-muted' : undefined}>
        {t(`admin.modules.install.steps.${step.name}`)}
      </span>
      <span className="text-muted">
        {t(`admin.modules.install.stepStates.${step.state}`)}
        {step.state === 'running' && step.percent != null
          ? ` ${t('admin.modules.install.progress.percent', { percent: step.percent })}`
          : null}
        {note ? ` (${note})` : null}
      </span>
    </li>
  )
}

/** Why the last install or uninstall failed, with what Docker printed. `texts` say which module it was. */
export function Failure({ job, texts }: { job: ModuleInstallJob; texts: ActionTexts }) {
  const { t } = useTranslation()
  const error = job.error ?? undefined
  return (
    <Alert tone="error">
      <div className="flex min-w-0 flex-col gap-1">
        <p>
          {job.action === 'install' ? texts.install : texts.uninstall}{' '}
          {error ? t(`admin.modules.install.errors.${error.code}`) : null}
        </p>
        {error ? (
          <p>
            {t('admin.modules.install.failedAt', { step: t(`admin.modules.install.steps.${error.step}`) })}
          </p>
        ) : null}
        {error && error.detail.length > 0 ? (
          <details>
            <summary className="cursor-pointer">{t('admin.modules.install.details')}</summary>
            <pre className="mt-1 max-h-48 overflow-auto text-xs whitespace-pre-wrap">
              {error.detail.join('\n')}
            </pre>
          </details>
        ) : null}
      </div>
    </Alert>
  )
}
