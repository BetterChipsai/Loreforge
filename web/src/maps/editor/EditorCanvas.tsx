import type { Map as LeafletMap } from 'leaflet'
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useMap } from 'react-leaflet'

import type { AreaShape, AreaView, MapView, PinView } from '@/api/maps'
import { cn } from '@/lib/cn'
import type { MapAnchor } from '@/maps/anchors'
import { clampShape, drawOrder, shapeSignature, stackKey } from '@/maps/areaGeometry'
import { MapArea } from '@/maps/MapArea'
import { MapCanvas } from '@/maps/MapCanvas'
import { mapSpace } from '@/maps/mapCoords'
import { PinMarker } from '@/maps/PinMarker'
import { placeKey } from '@/maps/places'

import { AreaHandles } from './AreaHandles'
import { DrawLayer } from './DrawLayer'
import type { Draft, DrawEvent, Tool } from './drawing'
import { areasOn, findArea, isSealed, pinsOn } from './editorModel'
import { openOf, type PlaceSelection } from './selection'

/**
 * Hands the Leaflet map to the editor (for the current view, the centre and panning to a pin) and
 * turns off Shift-drag box zoom, since Shift-click selects pins here, and double-click zoom, since
 * a click adds a pin here.
 */
function LeafletBridge({ onReady }: { onReady: (map: LeafletMap | null) => void }) {
  const leaflet = useMap()
  useEffect(() => {
    leaflet.boxZoom.disable()
    leaflet.doubleClickZoom.disable()
    onReady(leaflet)
    return () => onReady(null)
  }, [leaflet, onReady])
  return null
}

function additive(event: MouseEvent | KeyboardEvent): boolean {
  return event.shiftKey || event.ctrlKey || event.metaKey
}

export interface EditorCanvasProps {
  map: MapView
  floorId: string | null
  overlayIds: ReadonlySet<string>
  selection: PlaceSelection
  label: string
  /** What a click on the map does: add a pin, or set a point of the shape being drawn. */
  tool: Tool
  /** The shape being drawn with a shape tool. */
  draft: Draft | null
  /**
   * A plain click on the map with the pin tool. Clicks with Shift, Ctrl or Cmd held (meant for
   * selecting) and the second click of a double click add nothing.
   */
  onMapClick: (x: number, y: number) => void
  /** A step of drawing on the map: a point set, the first corner clicked, Enter, Backspace. */
  onDraw: (event: DrawEvent) => void
  /**
   * A pin was clicked (or Enter pressed on it); `additive` with Shift, Ctrl or Cmd held,
   * `keyboard` when it came from a key.
   */
  onActivate: (pin: PinView, additive: boolean, keyboard: boolean) => void
  /** An area's label chip was clicked (or Enter pressed on it), as for pins. */
  onActivateArea: (area: AreaView, additive: boolean, keyboard: boolean) => void
  onMove: (pin: PinView, x: number, y: number) => void
  /**
   * The open area got a new shape on the map (a handle or its label chip dragged, a corner removed),
   * in whole pixels. The editor shows it at once (a hold) and answers once the server has; until
   * then the canvas shows what was dragged.
   */
  onReshape: (area: AreaView, shape: AreaShape) => Promise<unknown>
  onLeaflet: (map: LeafletMap | null) => void
  /** With a shape tool, the ids of what describes the map: what to do next, and the keys. */
  drawingHelp?: string | undefined
  className?: string
}

/**
 * A shape dragged on the map, shown over the area's own until the editor's map has moved on: while
 * the drag lasts, and once it is dropped until the map shows another shape than the one it started
 * from (the change held there, or the server's answer). A refused change then shows the shape as it
 * was, never the dragged one again.
 */
interface ShapeDraft {
  areaId: string
  shape: AreaShape
  /** The signature of the area's shape when the drag began. */
  base: string
  committed: boolean
}

/**
 * The editor's map: every pin and area of the floor being edited (DMs see them all), sealed when
 * not every player can see them, and marked when selected. Pins are draggable. Areas are drawn
 * under the pins, largest first; their fills let clicks through, so a pin can be added inside an
 * area, and an area is selected by its label chip (or from the list). With a shape tool, clicks
 * set the points of a new area instead, and nothing else on the map takes them. The area whose
 * fields are open has edit handles, and its label chip moves it (with the pin tool).
 */
export function EditorCanvas({
  map,
  floorId,
  overlayIds,
  selection,
  label,
  tool,
  draft,
  onMapClick,
  onDraw,
  onActivate,
  onActivateArea,
  onMove,
  onReshape,
  onLeaflet,
  drawingHelp,
  className,
}: EditorCanvasProps) {
  const latest = useRef({ onActivate, onActivateArea, drawing: false })
  const drawing = (draft?.points.length ?? 0) > 0
  useLayoutEffect(() => {
    latest.current = { onActivate, onActivateArea, drawing }
  })
  // Click, Enter or Space selects a pin; with Shift, Ctrl or Cmd held, it adds the pin. Not while a
  // shape is being drawn: its points come first.
  const activate = useCallback((pin: PinView, _element: HTMLElement, event: MouseEvent | KeyboardEvent) => {
    if (latest.current.drawing) return
    latest.current.onActivate(pin, additive(event), event.type === 'keydown')
  }, [])
  const activateArea = useCallback((area: AreaView, _at: MapAnchor, event: MouseEvent | KeyboardEvent) => {
    if (latest.current.drawing) return
    latest.current.onActivateArea(area, additive(event), event.type === 'keydown')
  }, [])
  const mapClick = useCallback(
    (x: number, y: number, event: MouseEvent) => {
      if (additive(event) || event.detail > 1) return
      onMapClick(x, y)
    },
    [onMapClick],
  )
  // Keyed on the numbers, not the image object every reply replaces: every pin and area reads it.
  const width = map.image?.width
  const height = map.image?.height
  const nativeZoom = map.image?.nativeZoom
  const space = useMemo(
    () =>
      width !== undefined && height !== undefined && nativeZoom !== undefined
        ? mapSpace({ width, height, nativeZoom })
        : null,
    [width, height, nativeZoom],
  )
  const groups = useMemo(() => new Map((map.groups ?? []).map((group) => [group.id, group])), [map.groups])
  const pins = useMemo(() => pinsOn(map, floorId), [map, floorId])
  const areas = useMemo(() => drawOrder(areasOn(map, floorId)), [map, floorId])
  const areaStack = stackKey(areas)
  const shapeTool = tool !== 'pin'

  // The open area, edited on the map with the pin tool (a shape tool's clicks are the new shape's).
  const openId = shapeTool ? null : openOf(selection, 'area')
  const [shapeDraft, setShapeDraft] = useState<ShapeDraft | null>(null)
  const drafted = shapeDraft ? findArea(map, shapeDraft.areaId) : undefined
  // Dropped and moved on from (or gone): the map shows what it holds now.
  if (shapeDraft && shapeDraft.committed && (!drafted || shapeSignature(drafted.shape) !== shapeDraft.base)) {
    setShapeDraft(null)
  }
  const latestReshape = useRef({ map, onReshape })
  useLayoutEffect(() => {
    latestReshape.current = { map, onReshape }
  })
  const reshaping = useCallback((area: AreaView, shape: AreaShape | null) => {
    setShapeDraft((current) => {
      if (!shape) return null
      const stored = findArea(latestReshape.current.map, area.id)
      const base =
        current?.areaId === area.id && !current.committed
          ? current.base
          : shapeSignature(stored?.shape ?? area.shape)
      return { areaId: area.id, shape, base, committed: false }
    })
  }, [])
  const reshaped = useCallback((area: AreaView, shape: AreaShape) => {
    const stored = findArea(latestReshape.current.map, area.id)
    if (!stored) return
    const draft: ShapeDraft = {
      areaId: area.id,
      shape,
      base: shapeSignature(stored.shape),
      committed: true,
    }
    setShapeDraft(draft)
    // Answered either way: whatever the map shows then is what stands.
    const settle = () => setShapeDraft((current) => (current === draft ? null : current))
    void latestReshape.current.onReshape(stored, shape).then(settle, settle)
  }, [])
  /** The shape an area is drawn with: a drag's, or (the open one) its own pulled onto the image. */
  const shapeOf = (area: AreaView): AreaShape => {
    if (shapeDraft?.areaId === area.id) return shapeDraft.shape
    return area.id === openId && space ? clampShape(area.shape, space) : area.shape
  }
  const openArea = openId !== null ? areas.find((area) => area.id === openId) : undefined

  return (
    <div className={className}>
      <MapCanvas
        map={map}
        floorId={floorId}
        overlayIds={overlayIds}
        label={label}
        // With a shape tool the draw layer takes the clicks, also those past the image's edge.
        onMapClick={shapeTool ? undefined : mapClick}
        className={cn('size-full', shapeTool && 'lf-map--drawing')}
      >
        <LeafletBridge onReady={onLeaflet} />
        {space
          ? areas.map((area) => {
              const shape = shapeOf(area)
              const open = area.id === openId
              return (
                <MapArea
                  key={area.id}
                  area={shape === area.shape ? area : { ...area, shape }}
                  group={area.groupId ? groups.get(area.groupId) : undefined}
                  space={space}
                  selected={selection.ids.has(placeKey('area', area.id))}
                  sealed={isSealed(area)}
                  interactive={false}
                  onActivate={activateArea}
                  movable={open}
                  onReshaping={open ? reshaping : undefined}
                  onReshaped={open ? reshaped : undefined}
                  stack={areaStack}
                />
              )
            })
          : null}
        {space
          ? pins.map((pin) => (
              <PinMarker
                key={pin.id}
                pin={pin}
                group={pin.groupId ? groups.get(pin.groupId) : undefined}
                space={space}
                selected={selection.ids.has(placeKey('pin', pin.id))}
                sealed={isSealed(pin)}
                draggable
                onActivate={activate}
                onMove={onMove}
              />
            ))
          : null}
        {space && openArea ? (
          <AreaHandles
            key={openArea.id}
            shape={shapeOf(openArea)}
            space={space}
            onDraft={(shape) => reshaping(openArea, shape)}
            onCommit={(shape) => reshaped(openArea, shape)}
          />
        ) : null}
        {space && draft ? (
          <DrawLayer draft={draft} space={space} onDraw={onDraw} describedBy={drawingHelp} />
        ) : null}
      </MapCanvas>
    </div>
  )
}
