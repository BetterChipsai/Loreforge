import { Check, CircleAlert, LoaderCircle } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { cn } from '@/lib/cn'

import type { SaveState } from './writes'

/** The editor's status line: saving, saved (or what just happened), or what went wrong. */
export function SaveStatus({ state, className }: { state: SaveState; className?: string }) {
  const { t } = useTranslation('mapEditor')
  return (
    <p role="status" className={cn('flex min-h-6 items-start gap-1.5 text-sm text-muted', className)}>
      {state.kind === 'saving' ? (
        <>
          <LoaderCircle className="mt-0.5 size-4 shrink-0 animate-spin" aria-hidden />
          {t('status.saving')}
        </>
      ) : state.kind === 'saved' ? (
        <>
          <Check className="mt-0.5 size-4 shrink-0 text-verdigris" aria-hidden />
          {state.message ?? t('status.saved')}
        </>
      ) : state.kind === 'error' ? (
        <>
          <CircleAlert className="mt-0.5 size-4 shrink-0 text-wax" aria-hidden />
          <span className="text-ink">{state.message}</span>
        </>
      ) : null}
    </p>
  )
}
