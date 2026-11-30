import L, { type LeafletEvent, type LeafletKeyboardEvent, type LeafletMouseEvent } from 'leaflet'
import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { Circle, Marker, Polygon, useMap } from 'react-leaflet'

import type { AreaShape, AreaView, PinColor, PinGroupView } from '@/api/maps'
import { cn } from '@/lib/cn'

import { type MapAnchor, pointAnchor } from './anchors'
import { labelPoint, roundShape, shapeSignature, translateShape } from './areaGeometry'
import { AREA_LABEL_PANE } from './MapCanvas'
import { type LatLngTuple, leafletShape, type MapSpace, toLatLng, toPixel } from './mapCoords'
import { areaColor, pinColorClass } from './pinStyle'

export interface MapAreaProps {
  area: AreaView
  /** The area's group, for its default colour. */
  group?: PinGroupView
  space: MapSpace
  /** Drawn bolder: a deep link's target or a search match. */
  highlighted?: boolean
  /**
   * Part of the DM's selection. Given at all (in the editor), the label chip is a toggle button that
   * says whether it is selected (`aria-pressed`).
   */
  selected?: boolean
  /** Not every player can see it: drawn with the seal and said in its name, for DMs only. */
  sealed?: boolean
  /**
   * Whether a click on the fill activates the area (the viewer). Off (the editor), clicks fall
   * through to the map, so a pin can be placed inside an area; the label chip still activates it.
   */
  interactive?: boolean
  /**
   * A click on the fill or the label chip, or Enter or Space on the chip. `anchor` says where a
   * popover goes (the point clicked, or the chip) and where focus returns; `event` tells whether
   * Shift, Ctrl or Cmd was held.
   */
  onActivate?: (area: AreaView, anchor: MapAnchor, event: MouseEvent | KeyboardEvent) => void
  /** Pointer over the label chip (`element`) and off it again (`null`), for hover cards. */
  onHover?: (area: AreaView, element: HTMLElement | null) => void
  /**
   * The label chip can be dragged to move the whole area (the editor's open area). The shape
   * follows while it is dragged (`onReshaping`); the chip stays where the pointer puts it.
   */
  movable?: boolean
  /** The shape while the chip is dragged; `null` when the drag moved nothing after all. */
  onReshaping?: (area: AreaView, shape: AreaShape | null) => void
  /** The shape once the chip is dropped, kept on the image and in whole pixels. */
  onReshaped?: (area: AreaView, shape: AreaShape) => void
  /**
   * Changes whenever the areas drawn with this one change: which they are, or the kind of a shape
   * (`stackKey`). Each area then moves its path and its label chip to the front in turn, so both
   * keep the order they are rendered in (largest first) even after a legend toggle adds some back
   * at the end, or a new kind of shape builds a new path: the fills stack that way, and the
   * keyboard reaches the chips that way.
   */
  stack?: string
}

/** The classes of an area's path: its colour (`--pin`) and state, all styled in maps.css. */
function pathClasses(
  color: PinColor,
  state: { highlighted: boolean; selected: boolean; sealed: boolean },
): string {
  return cn(
    'lf-area',
    pinColorClass(color),
    state.highlighted && 'lf-area--highlighted',
    state.selected && 'lf-area--selected',
    state.sealed && 'lf-area--sealed',
  )
}

function words(classes: string | undefined): string[] {
  return (classes ?? '').split(' ').filter(Boolean)
}

/**
 * One area on a map (ADR-135): a polygon, rectangle or circle filled in its colour, plus a label
 * chip at its label point. The shape is an SVG path whose colour and state come only from CSS
 * classes: Leaflet's `className` option at construction, so every `<path>` it builds starts out
 * right, then the option and the live element's classes on change. No style attribute, no colour
 * in JavaScript (CSP). The chip is a marker in its own pane, drawn by React through a portal: it is
 * the focusable button named by the label and its kind ("The Grimwood, area", so it isn't taken for
 * a pin of the same name) that Enter or Space activates, so areas work from the keyboard. Memoized,
 * so the map moving redraws nothing.
 */
export const MapArea = memo(function MapArea({
  area,
  group,
  space,
  highlighted = false,
  selected,
  sealed = false,
  interactive = true,
  onActivate,
  onHover,
  movable = false,
  onReshaping,
  onReshaped,
  stack,
}: MapAreaProps) {
  const { t } = useTranslation('maps')
  const leaflet = useMap()
  const [element] = useState(() => document.createElement('div'))
  const marker = useRef<L.Marker>(null)
  const polygon = useRef<L.Polygon>(null)
  const circle = useRef<L.Circle>(null)

  // The shape by its signature first: a refetched map hands back a new object for the same shape,
  // which must not move Leaflet's layers.
  const signature = shapeSignature(area.shape)
  // eslint-disable-next-line react-hooks/exhaustive-deps -- keyed on the signature on purpose
  const shape = useMemo(() => area.shape, [signature])
  const geometry = useMemo(() => leafletShape(space, shape), [space, shape])
  const position = useMemo(() => {
    const point = labelPoint(shape)
    return toLatLng(space, point.x, point.y)
  }, [space, shape])

  const color = areaColor(area, group)
  const classes = pathClasses(color, { highlighted, selected: Boolean(selected), sealed })
  useEffect(() => {
    const layer = polygon.current ?? circle.current
    if (!layer) return
    const before = layer.options.className
    if (before === classes) return
    layer.options.className = classes
    const path = layer.getElement()
    if (path) {
      path.classList.remove(...words(before))
      path.classList.add(...words(classes))
    }
  }, [classes])
  // Every area runs this in turn, in the order they are rendered. A new kind of shape is a new
  // layer, added last, so the stack key changes with it: one area alone moving to the front would
  // lie over smaller ones.
  useEffect(() => {
    if (stack === undefined) return
    const path = polygon.current ?? circle.current
    path?.bringToFront()
    const chip = marker.current?.getElement()
    if (!chip?.parentNode) return
    // Moving an element takes the keyboard off it: give it back.
    const focused = chip === document.activeElement
    chip.parentNode.appendChild(chip)
    if (focused) chip.focus({ preventScroll: true })
  }, [stack])

  // Leaflet's own element is the button (`role=button`, focusable): its state and name go there.
  const name = sealed ? t('areaSealed', { label: area.label }) : t('areaName', { label: area.label })
  useEffect(() => {
    const button = marker.current?.getElement()
    if (!button) return
    if (selected === undefined) button.removeAttribute('aria-pressed')
    else button.setAttribute('aria-pressed', String(selected))
    button.setAttribute('aria-label', name)
  }, [selected, name])

  // `iconSize: undefined` replaces DivIcon's 12 px default, so Leaflet sets no size and no margins:
  // the chip is as large as its content, at least a 32 px target (maps.css), and centred on its
  // point by the CSS `translate` property, which adds to the transform Leaflet positions it with.
  const icon = useMemo(
    () => L.divIcon({ html: element, className: 'lf-area-label-icon', iconSize: undefined }),
    [element],
  )
  const chip = useCallback(() => marker.current?.getElement() ?? element, [element])
  // While the chip is dragged, its position stays what it was: Leaflet moves the marker, and React
  // setting it as well would fight the drag. The shape follows, kept on the image.
  const [frozen, setFrozen] = useState<LatLngTuple | null>(null)
  const move = useRef<{ from: { x: number; y: number }; shape: AreaShape; latest: AreaShape } | null>(null)
  const chipHandlers = useMemo(
    () => ({
      click: (event: LeafletMouseEvent) => {
        const target = chip()
        onActivate?.(area, { anchor: target, focus: target }, event.originalEvent)
      },
      // Leaflet only handles keys on markers that open its own popups, so Enter and Space are ours.
      keydown: (event: LeafletKeyboardEvent) => {
        const key = event.originalEvent.key
        if (key !== 'Enter' && key !== ' ') return
        event.originalEvent.preventDefault()
        const target = chip()
        onActivate?.(area, { anchor: target, focus: target }, event.originalEvent)
      },
      mouseover: () => onHover?.(area, chip()),
      mouseout: () => onHover?.(area, null),
      dragstart: (event: LeafletEvent) => {
        const { lat, lng } = (event.target as L.Marker).getLatLng()
        move.current = { from: toPixel(space, lat, lng), shape, latest: shape }
        setFrozen(position)
      },
      drag: (event: LeafletEvent) => {
        const current = move.current
        if (!current) return
        const { lat, lng } = (event as LeafletMouseEvent).latlng
        const to = toPixel(space, lat, lng)
        current.latest = translateShape(current.shape, to.x - current.from.x, to.y - current.from.y, space)
        onReshaping?.(area, current.latest)
      },
      dragend: () => {
        const current = move.current
        move.current = null
        setFrozen(null)
        if (!current) return
        const moved = roundShape(current.latest, space)
        if (shapeSignature(moved) === shapeSignature(roundShape(current.shape, space)))
          onReshaping?.(area, null)
        else onReshaped?.(area, moved)
      },
    }),
    [area, chip, onActivate, onHover, onReshaping, onReshaped, position, shape, space],
  )
  const pathHandlers = useMemo(
    () =>
      interactive
        ? {
            click: (event: LeafletMouseEvent) =>
              onActivate?.(
                area,
                { anchor: pointAnchor(leaflet, event.latlng), focus: chip() },
                event.originalEvent,
              ),
          }
        : undefined,
    [area, chip, interactive, leaflet, onActivate],
  )

  return (
    <>
      {geometry.kind === 'circle' ? (
        <Circle
          key="circle"
          ref={circle}
          center={geometry.centre}
          radius={geometry.radius}
          className={classes}
          interactive={interactive}
          // A click on an area is the area's, not also the map's.
          bubblingMouseEvents={false}
          eventHandlers={pathHandlers}
        />
      ) : (
        <Polygon
          key="polygon"
          ref={polygon}
          positions={geometry.positions}
          className={classes}
          interactive={interactive}
          bubblingMouseEvents={false}
          eventHandlers={pathHandlers}
        />
      )}
      <Marker
        ref={marker}
        position={frozen ?? position}
        icon={icon}
        keyboard
        draggable={movable}
        pane={AREA_LABEL_PANE}
        eventHandlers={chipHandlers}
        zIndexOffset={highlighted || selected ? 1000 : 0}
      />
      {createPortal(
        <span
          className={cn(
            'lf-area-label',
            pinColorClass(color),
            !area.showLabel && 'lf-area-label--compact',
            highlighted && 'lf-area-label--highlighted',
            selected && 'lf-area-label--selected',
            sealed && 'lf-area-label--sealed',
          )}
          data-area-id={area.id}
        >
          <span className="lf-area-label__swatch" aria-hidden />
          <span className={area.showLabel ? 'lf-area-label__text' : 'sr-only'}>{area.label}</span>
        </span>,
        element,
      )}
    </>
  )
})
