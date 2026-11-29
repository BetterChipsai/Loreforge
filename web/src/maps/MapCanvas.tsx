import 'leaflet/dist/leaflet.css'
import './maps.css'

import L from 'leaflet'
import { type ReactNode, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ImageOverlay, MapContainer, useMap, useMapEvents, ZoomControl } from 'react-leaflet'

import { type MapImage, mapImageUrl, mapTileTemplate, type MapView } from '@/api/maps'
import { cn } from '@/lib/cn'

import {
  focusPlan,
  imageBounds,
  type MapFocus,
  mapSpace,
  type MapSpace,
  tileOptions,
  toPixel,
  zoomRange,
} from './mapCoords'
import { QuietTileLayer } from './quietTileLayer'

export type { MapFocus } from './mapCoords'

/**
 * Leaflet panes of our own, above its overlay pane (400, where areas' paths are drawn) and its
 * marker pane (600, pins): areas' label chips at 550 lie over every area and under the pins, and
 * the editor's handles at 640 over the pins. The z-index is set on the pane element itself,
 * through the CSSOM (CSP-safe, and Leaflet's documented way): a style sheet rule would tie with
 * leaflet.css's `.leaflet-pane`, and editor chunks load maps.css before it. The z-index alone
 * decides the stacking, so the chips' pane goes before the marker pane in the document: the
 * keyboard reaches the areas (largest first) before the pins, in the order they are drawn.
 */
export const AREA_LABEL_PANE = 'lfAreaLabels'
export const HANDLE_PANE = 'lfHandles'
const PANES: readonly { name: string; zIndex: string; before?: string }[] = [
  { name: AREA_LABEL_PANE, zIndex: '550', before: 'markerPane' },
  { name: HANDLE_PANE, zIndex: '640' },
]

export interface MapCanvasProps {
  map: MapView
  /** The floor shown instead of the base image; `null` shows the base. */
  floorId: string | null
  /** Overlays shown on top, by id. */
  overlayIds: ReadonlySet<string>
  /** Opens here (a deep-linked pin, or an area's box); otherwise at the map's default view, or fitted. */
  focus?: MapFocus | null
  /** The map region's accessible name. */
  label: string
  /**
   * Click on the map itself (not a pin), in base-image pixels (the editor adds pins this way). The
   * browser's event says which keys were held and whether it was part of a double click.
   */
  onMapClick?: (x: number, y: number, event: MouseEvent) => void
  /** Pins, areas and other map children; rendered only once the map has an image. */
  children?: ReactNode
  className?: string
}

function usePrefersReducedMotion(): boolean {
  const [reduced, setReduced] = useState(() => window.matchMedia('(prefers-reduced-motion: reduce)').matches)
  useEffect(() => {
    const query = window.matchMedia('(prefers-reduced-motion: reduce)')
    const update = () => setReduced(query.matches)
    query.addEventListener('change', update)
    return () => query.removeEventListener('change', update)
  }, [])
  return reduced
}

/**
 * The pane every image of a map is drawn in, whether served whole or as tiles, so their `zIndex`
 * alone decides the stacking: the base or floor at 1, the overlays above it in their order. Mount
 * order never does (a new floor is added last, yet stays under the overlays).
 */
const IMAGE_PANE = 'tilePane'
const GROUND_Z = 1

/** One image of the map (base, floor or overlay), stretched to the base image's bounds. */
function MapImageLayer({
  image,
  space,
  opacity = 1,
  zIndex,
}: {
  image: MapImage
  space: MapSpace
  opacity?: number
  zIndex: number
}) {
  const bounds = useMemo(() => imageBounds(space), [space])
  if (!image.tiled) {
    return (
      <ImageOverlay
        url={mapImageUrl(image.id, 'image')}
        bounds={bounds}
        opacity={opacity}
        zIndex={zIndex}
        pane={IMAGE_PANE}
      />
    )
  }
  return <Tiles image={image} space={space} opacity={opacity} zIndex={zIndex} />
}

/** A tiled image, through `QuietTileLayer`, so the CSP never sees a `data:` image. */
function Tiles({
  image,
  space,
  opacity,
  zIndex,
}: {
  image: MapImage
  space: MapSpace
  opacity: number
  zIndex: number
}) {
  const leaflet = useMap()
  const layer = useRef<L.TileLayer | null>(null)
  const latest = useRef({ opacity, zIndex })
  useEffect(() => {
    latest.current = { opacity, zIndex }
    layer.current?.setOpacity(opacity)
    layer.current?.setZIndex(zIndex)
  }, [opacity, zIndex])
  // Keyed on what the tiles depend on, not on object identity: a refetched map that hands back new
  // objects for the same image must not tear the layer down (tiles would flicker on every write).
  const { id, width, height, nativeZoom } = image
  const { width: baseWidth, height: baseHeight, nativeZoom: baseZoom } = space
  useEffect(() => {
    const options = tileOptions(
      { width: baseWidth, height: baseHeight, nativeZoom: baseZoom },
      { width, height, nativeZoom },
    )
    const created = new QuietTileLayer(mapTileTemplate(id), {
      tileSize: L.point(options.tileSize.x, options.tileSize.y),
      zoomOffset: options.zoomOffset,
      minNativeZoom: options.minNativeZoom,
      maxNativeZoom: options.maxNativeZoom,
      minZoom: options.minZoom,
      maxZoom: options.maxZoom,
      bounds: options.bounds,
      noWrap: true,
      pane: IMAGE_PANE,
      opacity: latest.current.opacity,
      zIndex: latest.current.zIndex,
    }).addTo(leaflet)
    layer.current = created
    return () => {
      created.remove()
      layer.current = null
    }
  }, [leaflet, id, width, height, nativeZoom, baseWidth, baseHeight, baseZoom])
  return null
}

/** The key of a focus, so a new object for the same place doesn't move the map. */
function focusKey(focus: MapFocus | null | undefined): string | null {
  if (!focus) return null
  if ('box' in focus) return `box:${focus.box.minX},${focus.box.minY},${focus.box.maxX},${focus.box.maxY}`
  return `${focus.x},${focus.y},${focus.zoom ?? ''}`
}

function InitialView({ space, focus, map }: { space: MapSpace; focus?: MapFocus | null; map: MapView }) {
  const leaflet = useMap()
  // Only when the map opens or the focus changes (a new deep link), never on refetches.
  const target = focusKey(focus)
  useEffect(() => {
    const plan = focusPlan(space, focus, map.defaultView)
    switch (plan.kind) {
      case 'view':
        leaflet.setView(plan.centre, plan.zoom)
        break
      case 'fit':
        leaflet.fitBounds(plan.bounds, { padding: [32, 32], maxZoom: plan.maxZoom })
        break
      case 'whole':
        leaflet.fitBounds(imageBounds(space))
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- see above
  }, [leaflet, target])
  return null
}

/**
 * Creates the panes above once per Leaflet map (the container is remounted per map and base
 * image), during render, so they exist before any child adds a layer to them. Idempotent, so
 * StrictMode's second call finds them.
 */
function MapPanes() {
  const leaflet = useMap()
  useState(() => {
    for (const { name, zIndex, before } of PANES) {
      if (leaflet.getPane(name)) continue
      const pane = leaflet.createPane(name)
      pane.style.zIndex = zIndex
      if (before) leaflet.getPane(before)?.before(pane)
    }
    return null
  })
  return null
}

function ClickHandler({ space, onMapClick }: { space: MapSpace; onMapClick?: MapCanvasProps['onMapClick'] }) {
  useMapEvents({
    click(event) {
      if (!onMapClick) return
      const { x, y } = toPixel(space, event.latlng.lat, event.latlng.lng)
      if (x >= 0 && y >= 0 && x <= space.width && y <= space.height) onMapClick(x, y, event.originalEvent)
    },
  })
  return null
}

/**
 * A map on screen (SPEC §8): Leaflet with `CRS.Simple`, the base image or the chosen floor, and
 * the chosen overlays on top, all stretched to the base image's bounds. Large images come as
 * tiles, smaller ones whole. Remounted per map and base image, so coordinates never mix. Vectors
 * (areas) use Leaflet's default SVG renderer, never canvas: their colours come from CSS classes on
 * the SVG paths (ADR-135), which a canvas can't take.
 */
export function MapCanvas({
  map,
  floorId,
  overlayIds,
  focus,
  label,
  onMapClick,
  children,
  className,
}: MapCanvasProps) {
  const { t } = useTranslation('maps')
  const reduced = usePrefersReducedMotion()
  const base = map.image
  const space = useMemo(() => (base ? mapSpace(base) : null), [base])
  if (!base || !space) return null

  const floor = floorId
    ? map.layers?.find((layer) => layer.id === floorId && layer.kind === 'floor')
    : undefined
  const ground = floor?.image ?? base
  // Each overlay keeps its place in the map's order, whichever others are on.
  const overlays = (map.layers ?? []).flatMap((layer, index) =>
    layer.kind === 'overlay' && overlayIds.has(layer.id) && layer.image
      ? [{ layer, image: layer.image, zIndex: GROUND_Z + 1 + index }]
      : [],
  )
  const range = zoomRange(space)
  const bounds = imageBounds(space)
  const padding = Math.max(space.width, space.height) / 2 ** space.nativeZoom

  return (
    <div role="region" aria-label={label} className={cn('lf-map', className)}>
      <MapContainer
        key={`${map.id}:${base.id}`}
        crs={L.CRS.Simple}
        minZoom={range.min}
        maxZoom={range.max}
        zoomSnap={0.5}
        maxBounds={[
          [bounds[0][0] - padding, bounds[0][1] - padding],
          [bounds[1][0] + padding, bounds[1][1] + padding],
        ]}
        maxBoundsViscosity={0.8}
        attributionControl={false}
        zoomControl={false}
        zoomAnimation={!reduced}
        fadeAnimation={!reduced}
        markerZoomAnimation={!reduced}
        className="size-full"
      >
        <MapPanes />
        <ZoomControl position="topleft" zoomInTitle={t('zoomIn')} zoomOutTitle={t('zoomOut')} />
        <InitialView space={space} focus={focus} map={map} />
        <ClickHandler space={space} onMapClick={onMapClick} />
        <MapImageLayer key={ground.id} image={ground} space={space} zIndex={GROUND_Z} />
        {overlays.map(({ layer, image, zIndex }) => (
          <MapImageLayer key={image.id} image={image} space={space} opacity={layer.opacity} zIndex={zIndex} />
        ))}
        {children}
      </MapContainer>
    </div>
  )
}
