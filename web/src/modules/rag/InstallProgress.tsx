import { Check, Circle, LoaderCircle, Minus, X } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { Alert } from '@/components/ui/alert'

import type { RagInstallJob } from './api/client'

/** Which module a job belongs to: the words around its steps differ, the steps do not. */
export type Subject = 'sourcebooks' | 'assistant'

type Step = RagInstallJob['steps'][number]

const STEP_ICONS = {
  pending: Circle,
  running: LoaderCircle,
  done: Check,
  skipped: Minus,
  failed: X,
} as const

/** A running install or uninstall, step by step. */
export function Progress({ job, subject = 'sourcebooks' }: { job: RagInstallJob; subject?: Subject }) {
  const { t } = useTranslation('rag')
  return (
    <div className="flex flex-col gap-2">
      <p className="text-sm text-muted">
        {job.action === 'install'
          ? t(subject === 'assistant' ? 'assistant.progress.install' : 'install.progress.install')
          : t(subject === 'assistant' ? 'assistant.progress.uninstall' : 'install.progress.uninstall')}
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
export function Failure({ job, subject = 'sourcebooks' }: { job: RagInstallJob; subject?: Subject }) {
  const { t } = useTranslation('rag')
  const error = job.error ?? undefined
  return (
    <Alert tone="error">
      <div className="flex min-w-0 flex-col gap-1">
        <p>
          {job.action === 'install'
            ? t(subject === 'assistant' ? 'assistant.installFailed' : 'install.installFailed')
            : t(subject === 'assistant' ? 'assistant.uninstallFailed' : 'install.uninstallFailed')}{' '}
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
