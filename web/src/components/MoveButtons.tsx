import { ArrowDown, ArrowUp } from 'lucide-react'
import { useEffect, useId, useLayoutEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'

import { Button } from '@/components/ui/button'

type Step = -1 | 1

/**
 * The move button pressed last, anywhere: only its item takes focus back when it has moved, so
 * two lists (or two items) never fight over it.
 */
let pressed: { owner: string; step: Step } | null = null

/**
 * Up and down within a list, for the item at `index` of `count`. At either end the button stays
 * focusable but does nothing and says so.
 *
 * Focus stays with the moved item, also when the move lands only after a server write. React
 * keeps focus on a button whose row it moves, and should the browser have lost it on the way, the
 * pressed button gets it back. Once the item reaches an end, the pressed button turns
 * aria-disabled, so focus goes to the other one. Focus the user took elsewhere meanwhile stays.
 */
export function MoveButtons({
  name,
  index,
  count,
  onMove,
}: {
  /** The item's name, for the buttons' labels ("Move Towns up"). */
  name: string
  /** Where the item is in its list, from 0. */
  index: number
  /** How many items the list holds. */
  count: number
  onMove: (step: Step) => void
}) {
  const { t } = useTranslation()
  const owner = useId()
  const up = useRef<HTMLButtonElement>(null)
  const down = useRef<HTMLButtonElement>(null)
  const placed = useRef(index)
  const canUp = index > 0
  const canDown = index < count - 1

  useLayoutEffect(() => {
    if (placed.current === index) return
    placed.current = index
    if (pressed?.owner !== owner) return
    const focused = document.activeElement
    const lost = !focused || focused === document.body
    if (!lost && focused !== up.current && focused !== down.current) {
      pressed = null
      return
    }
    const [same, other] = pressed.step === -1 ? [up, down] : [down, up]
    const again = pressed.step === -1 ? canUp : canDown
    const target = again ? same : other
    target.current?.focus()
  }, [owner, index, canUp, canDown])

  useEffect(
    () => () => {
      if (pressed?.owner === owner) pressed = null
    },
    [owner],
  )

  const buttons: [Step, boolean, string, typeof ArrowUp, typeof up][] = [
    [-1, canUp, t('common.moveUp', { name }), ArrowUp, up],
    [1, canDown, t('common.moveDown', { name }), ArrowDown, down],
  ]
  return (
    <div className="flex shrink-0 gap-0.5">
      {buttons.map(([step, can, label, Icon, ref]) => (
        <Button
          key={step}
          ref={ref}
          variant="ghost"
          size="icon"
          className="size-8 aria-disabled:cursor-not-allowed aria-disabled:opacity-40"
          aria-label={label}
          title={label}
          aria-disabled={can ? undefined : true}
          onClick={() => {
            if (!can) return
            pressed = { owner, step }
            onMove(step)
          }}
        >
          <Icon aria-hidden />
        </Button>
      ))}
    </div>
  )
}
