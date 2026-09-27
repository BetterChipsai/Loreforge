import type { ReactNode } from 'react'

import { cn } from '@/lib/cn'

export function Badge({
  tone = 'neutral',
  children,
}: {
  tone?: 'neutral' | 'strong' | 'muted'
  children: ReactNode
}) {
  return (
    <span
      className={cn(
        'inline-flex items-center rounded-sm border px-1.5 py-0.5 text-xs font-medium',
        tone === 'neutral' && 'border-line-strong text-ink',
        tone === 'strong' && 'border-ink bg-ink text-on-ink',
        tone === 'muted' && 'border-line text-muted',
      )}
    >
      {children}
    </span>
  )
}
