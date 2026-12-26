import { Check, Circle, LoaderCircle, Minus, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import type { ModuleInstallJob } from '@/api/assistantInstaller'
import { Alert } from '@/components/ui/alert'

type Step = ModuleInstallJob['steps'][number]
type Action = ModuleInstallJob['action']
type ErrorCode = NonNullable<ModuleInstallJob['error']>['code']

/** The words around a job's steps, by what it does: they belong to the module. */
export interface ActionTexts {
  install: string
  uninstall: string
  /** Only a module that comes with the releases is updated (ADR-163). */
  update?: string
}

/** A module's own words for steps and errors. Without them, or for one they leave out, the shared ones show. */
export interface JobWords {
  step?: (name: Step['name'], action: Action) => string | undefined
  error?: (code: ErrorCode) => string | undefined
}

const STEP_ICONS = {
  pending: Circle,
  running: LoaderCircle,
  done: Check,
  skipped: Minus,
  failed: X,
} as const

interface JobProps {
  job: ModuleInstallJob
  texts: ActionTexts
  words?: JobWords
}

function useStepName({ job, words }: JobProps): (name: Step['name']) => string {
  const { t } = useTranslation()
  return (name) => words?.step?.(name, job.action) ?? t(`admin.modules.install.steps.${name}`)
}

/** A running install, update or uninstall, step by step. `texts` say which module it is. */
export function Progress(props: JobProps) {
  const { job, texts } = props
  const { t } = useTranslation()
  const stepName = useStepName(props)
  return (
    <div className="flex flex-col gap-2">
      <p className="text-sm text-muted">{texts[job.action]}</p>
      <ol className="flex flex-col gap-1 text-sm" aria-label={t('admin.modules.install.progress.steps')}>
        {job.steps.map((step, index) => (
          <StepRow key={`${step.name}-${index}`} step={step} name={stepName(step.name)} />
        ))}
      </ol>
    </div>
  )
}

function StepRow({ step, name }: { step: Step; name: string }) {
  const { t } = useTranslation()
  const Icon = STEP_ICONS[step.state]
  const note = step.note && step.note !== 'other' ? t(`admin.modules.install.notes.${step.note}`) : null
  return (
    <li className="flex items-center gap-2">
      <Icon aria-hidden className={step.state === 'running' ? 'size-4 animate-spin' : 'size-4'} />
      <span className={step.state === 'pending' ? 'text-muted' : undefined}>{name}</span>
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

/** Why the last install, update or uninstall failed, with what Docker printed. `texts` say which module it was. */
export function Failure(props: JobProps) {
  const { job, texts, words } = props
  const { t } = useTranslation()
  const stepName = useStepName(props)
  const error = job.error ?? undefined
  return (
    <Alert tone="error">
      <div className="flex min-w-0 flex-col gap-1">
        <p>
          {texts[job.action]}{' '}
          {error ? (words?.error?.(error.code) ?? t(`admin.modules.install.errors.${error.code}`)) : null}
        </p>
        {error ? <p>{t('admin.modules.install.failedAt', { step: stepName(error.step) })}</p> : null}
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
