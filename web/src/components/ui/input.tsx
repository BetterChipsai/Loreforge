import type { ComponentProps } from 'react'

import { cn } from '@/lib/cn'

export function Input({ className, type = 'text', ...props }: ComponentProps<'input'>) {
  return (
    <input
      type={type}
      className={cn(
        'h-10 w-full rounded-sm border border-control-border bg-surface px-3 text-base text-ink placeholder:text-muted',
        'disabled:cursor-not-allowed disabled:opacity-60 aria-[invalid=true]:border-wax',
        className,
      )}
      {...props}
    />
  )
}
