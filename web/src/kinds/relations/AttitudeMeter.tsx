import { useTranslation } from 'react-i18next'

import { cn } from '@/lib/cn'

/**
 * An attitude from −3 (hostile) to +3 (devoted), as a small meter (SPEC §5.3). The number is in
 * the accessible name; the cells only repeat it.
 */
export function AttitudeMeter({ value, label }: { value: number; label: string }) {
  const { t } = useTranslation()
  const cells = [-3, -2, -1, 0, 1, 2, 3]
  return (
    <span
      role="img"
      aria-label={t('relation.attitudeValue', { label, value: value > 0 ? `+${value}` : String(value) })}
      className="inline-flex items-center gap-1.5 text-xs text-muted"
    >
      <span aria-hidden>{label}</span>
      <span aria-hidden className="inline-flex gap-px">
        {cells.map((cell) => {
          const filled = (value > 0 && cell > 0 && cell <= value) || (value < 0 && cell < 0 && cell >= value)
          return (
            <span
              key={cell}
              className={cn(
                'h-2.5 w-2',
                cell === 0 ? 'bg-line' : 'bg-ink/10',
                filled && value > 0 && 'bg-verdigris',
                filled && value < 0 && 'bg-wax',
              )}
            />
          )
        })}
      </span>
    </span>
  )
}
