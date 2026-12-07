import { CircleAlert, CircleCheck, Info, TriangleAlert } from 'lucide-react'
import type { ReactNode } from 'react'

import { cn } from '@/lib/cn'

const icons = { error: CircleAlert, success: CircleCheck, info: Info, warning: TriangleAlert } as const

/**
 * A message block. Errors are announced (role="alert"); other tones are polite status updates. A
 * warning is for something that is not broken but that the reader must know before going on, such
 * as data leaving the network: it has its own icon and a heavier edge, never colour alone.
 */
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
        tone === 'warning' && 'border-l-4 border-wax/50 text-ink',
        className,
      )}
    >
      <Icon
        className={cn(
          'mt-0.5 size-4 shrink-0',
          tone === 'error' || tone === 'warning'
            ? 'text-wax'
            : tone === 'success'
              ? 'text-verdigris'
              : 'text-muted',
        )}
        aria-hidden
      />
      <div className="min-w-0">{children}</div>
    </div>
  )
}
