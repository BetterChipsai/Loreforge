import { Circle, type LucideIcon, MapPin, Pentagon, RectangleHorizontal } from 'lucide-react'
import { useId } from 'react'
import { useTranslation } from 'react-i18next'

import { type Tool, TOOLS } from './drawing'
import { Tile } from './PinLookFields'

const ICONS: Record<Tool, LucideIcon> = {
  pin: MapPin,
  polygon: Pentagon,
  rectangle: RectangleHorizontal,
  circle: Circle,
}

/**
 * What a click on the map does (ADR-135): add a pin, or draw an area as a polygon, a rectangle or
 * a circle. Native radio buttons of one group, so the arrow keys move between the tools.
 */
export function ToolSwitch({ value, onChange }: { value: Tool; onChange: (tool: Tool) => void }) {
  const { t } = useTranslation('mapEditor')
  const name = useId()
  return (
    <fieldset>
      <legend className="sr-only">{t('tools.legend')}</legend>
      <div className="grid grid-cols-4 gap-1">
        {TOOLS.map((tool) => {
          const Icon = ICONS[tool]
          const label = t(`tools.${tool}`)
          return (
            <Tile
              key={tool}
              name={name}
              checked={value === tool}
              label={label}
              onChoose={() => onChange(tool)}
            >
              <Icon aria-hidden className="size-4" />
              {/* Named once, by the tile's own label. */}
              <span aria-hidden className="px-1">
                {label}
              </span>
            </Tile>
          )
        })}
      </div>
    </fieldset>
  )
}
