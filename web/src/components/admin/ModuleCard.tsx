import { type ReactNode, useId } from 'react'

import { cn } from '@/lib/cn'

/** One optional capability on Admin → Modules (ADR-144, ADR-147). */
export function ModuleCard({ title, children }: { title: string; children: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="flex flex-col gap-4 rounded-md border border-line p-4">
      <h2 id={id} className="font-serif text-xl font-semibold">
        {title}
      </h2>
      {children}
    </section>
  )
}

export interface ModuleSwitchProps {
  /** What the switch does, e.g. "Allow AI agents". */
  label: string
  /** The current state in words ("On", "Off"). */
  stateLabel: string
  hint: ReactNode
  checked: boolean
  disabled: boolean
  onToggle: () => void
}

/** A module's on/off switch, with its label and a hint beside it. */
export function ModuleSwitch({ label, stateLabel, hint, checked, disabled, onToggle }: ModuleSwitchProps) {
  const switchId = useId()
  const hintId = useId()
  return (
    <div className="flex items-start gap-3">
      <button
        id={switchId}
        type="button"
        role="switch"
        aria-checked={checked}
        aria-describedby={hintId}
        aria-label={label}
        disabled={disabled}
        onClick={onToggle}
        className={cn(
          'relative mt-0.5 inline-flex h-6 w-11 shrink-0 items-center rounded-full border border-control-border transition-colors disabled:opacity-50',
          checked ? 'bg-ink' : 'bg-surface',
        )}
      >
        <span
          aria-hidden
          className={cn(
            'inline-block size-4 rounded-full transition-transform',
            checked ? 'translate-x-6 bg-on-ink' : 'translate-x-1 bg-muted',
          )}
        />
      </button>
      <div className="min-w-0">
        <label htmlFor={switchId} className="text-sm font-medium">
          {label}
          <span className="ml-2 font-normal text-muted">{stateLabel}</span>
        </label>
        <p id={hintId} className="mt-1 max-w-[68ch] text-sm text-muted">
          {hint}
        </p>
      </div>
    </div>
  )
}
