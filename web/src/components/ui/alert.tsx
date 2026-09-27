import { CircleAlert, CircleCheck, Info } from 'lucide-react'
import type { ReactNode } from 'react'

import { cn } from '@/lib/cn'

const icons = { error: CircleAlert, success: CircleCheck, info: Info } as const

/** A message block. Errors are announced (role="alert"); other tones are polite status updates. */
export function Alert({
  tone = 'info',
  children,
  className,
}: {
  tone?: keyof typeof icons
  children: ReactNode
  className?: string
}) {
  const Icon = icons[tone]
  return (
    <div
      role={tone === 'error' ? 'alert' : 'status'}
      className={cn(
        'flex items-start gap-2 rounded-sm border px-3 py-2.5 text-sm',
        tone === 'error' && 'border-wax/50 bg-wax-tint text-ink',
        tone === 'success' && 'border-verdigris/50 text-ink',
        tone === 'info' && 'border-line-strong text-ink',
        className,
      )}
    >
      <Icon
        className={cn(
          'mt-0.5 size-4 shrink-0',
          tone === 'error' ? 'text-wax' : tone === 'success' ? 'text-verdigris' : 'text-muted',
        )}
        aria-hidden
      />
      <div className="min-w-0">{children}</div>
    </div>
  )
}
