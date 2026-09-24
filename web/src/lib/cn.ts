import { type ClassValue, clsx } from 'clsx'
import { extendTailwindMerge } from 'tailwind-merge'

// Teach tailwind-merge our custom theme tokens (src/styles/index.css), otherwise it treats
// `text-read` as a colour and drops it next to `text-muted`.
const twMerge = extendTailwindMerge({
  extend: {
    theme: {
      text: ['read'],
      shadow: ['popover'],
    },
  },
})

/** Joins class names and resolves conflicting Tailwind utilities (last one wins). */
export function cn(...inputs: ClassValue[]): string {
  return twMerge(clsx(inputs))
}
