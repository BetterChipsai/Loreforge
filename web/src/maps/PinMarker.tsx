import L, { type LeafletEvent, type LeafletKeyboardEvent, type LeafletMouseEvent } from 'leaflet'
import { memo, useEffect, useMemo, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { Marker } from 'react-leaflet'

import type { PinGroupView, PinView } from '@/api/maps'
import { cn } from '@/lib/cn'

import { clampPixel, type MapSpace, toLatLng, toPixel } from './mapCoords'
import { PIN_ICONS, pinColorClass, pinLook } from './pinStyle'

export interface PinMarkerProps {
  pin: PinView
  /** The pin's group, for its default icon and colour. */
  group?: PinGroupView
  space: MapSpace
  /** Drawn larger and above the rest: a deep link's target or a search match. */
  highlighted?: boolean
  /**
   * Part of the DM's selection. Given at all (in the editor), the pin is a toggle button that says
   * whether it is selected (`aria-pressed`).
   */
  selected?: boolean
  /** Not every player can see it: drawn with the seal (DESIGN.md) and said in its name, for DMs only. */
  sealed?: boolean
  draggable?: boolean
  /**
   * Click, tap, or Enter or Space on the focused pin. `element` is the pin's own element, to anchor a
   * popover; `event` tells whether Shift, Ctrl or Cmd was held.
   */
  onActivate?: (pin: PinView, element: HTMLElement, event: MouseEvent | KeyboardEvent) => void
  /** After a drag: the new position in base-image pixels, kept on the image. */
  onMove?: (pin: PinView, x: number, y: number) => void
  /** Pointer over the pin (`element`) and off it again (`null`), for hover cards. */
  onHover?: (pin: PinView, element: HTMLElement | null) => void
}

/**
 * One pin on a map (SPEC §8). Leaflet positions a plain element; React draws the pin into it
 * through a portal, so no markup is ever built from strings (INV-7) and the pin's label is real
 * text: Leaflet makes the marker a focusable button, named by that label, that Enter or Space activates.
 * Memoized, so hundreds of pins don't redraw while the map moves.
 */
export const PinMarker = memo(function PinMarker({
  pin,
  group,
  space,
  highlighted = false,
  selected,
  sealed = false,
  draggable = false,
  onActivate,
  onMove,
  onHover,
}: PinMarkerProps) {
  const { t } = useTranslation('maps')
  const [element] = useState(() => document.createElement('div'))
  // Leaflet's own element is the button (`role=button`, focusable): its state and name go there.
  const marker = useRef<L.Marker>(null)
  const name = sealed ? t('pinSealed', { label: pin.label }) : null
  useEffect(() => {
    const button = marker.current?.getElement()
    if (!button) return
    if (selected === undefined) button.removeAttribute('aria-pressed')
    else button.setAttribute('aria-pressed', String(selected))
    if (name) button.setAttribute('aria-label', name)
    else button.removeAttribute('aria-label')
  }, [selected, name])
  const icon = useMemo(
    () => L.divIcon({ html: element, className: 'lf-pin-icon', iconSize: [32, 32], iconAnchor: [16, 16] }),
    [element],
  )
  const position = useMemo(() => toLatLng(space, pin.x, pin.y), [space, pin.x, pin.y])
  const eventHandlers = useMemo(
    () => ({
      click: (event: LeafletMouseEvent) => onActivate?.(pin, element, event.originalEvent),
      // Leaflet only handles keys on markers that open its own popups, so Enter and Space are ours.
      keydown: (event: LeafletKeyboardEvent) => {
        const key = event.originalEvent.key
        if (key !== 'Enter' && key !== ' ') return
        event.originalEvent.preventDefault()
        onActivate?.(pin, element, event.originalEvent)
      },
      dragend: (event: LeafletEvent) => {
        const { lat, lng } = (event.target as L.Marker).getLatLng()
        const point = toPixel(space, lat, lng)
        const { x, y } = clampPixel(space, point.x, point.y)
        onMove?.(pin, x, y)
      },
      mouseover: () => onHover?.(pin, element),
      mouseout: () => onHover?.(pin, null),
    }),
    [pin, element, space, onActivate, onMove, onHover],
  )
  const look = pinLook(pin, group)
  const Icon = PIN_ICONS[look.icon]

  return (
    <>
      <Marker
        ref={marker}
        position={position}
        icon={icon}
        keyboard
        draggable={draggable}
        eventHandlers={eventHandlers}
        zIndexOffset={highlighted || selected ? 1000 : 0}
      />
      {createPortal(
        <span
          className={cn(
            'lf-pin',
            pinColorClass(look.color),
            highlighted && 'lf-pin--highlighted',
            selected && 'lf-pin--selected',
            sealed && 'lf-pin--sealed',
          )}
          data-pin-id={pin.id}
        >
          <span className="lf-pin__badge">
            <Icon aria-hidden className="size-4" />
          </span>
          <span className={pin.showLabel ? 'lf-pin__label' : 'sr-only'}>{pin.label}</span>
        </span>,
        element,
      )}
    </>
  )
})
