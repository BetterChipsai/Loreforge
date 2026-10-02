import 'leaflet/dist/leaflet.css'
import './maps.css'

import L from 'leaflet'
import { type ReactNode, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ImageOverlay, MapContainer, useMap, useMapEvents, ZoomControl } from 'react-leaflet'

import { type MapImage, mapImageUrl, mapTileTemplate, type MapView } from '@/api/maps'
import { cn } from '@/lib/cn'

import {
  imageBounds,
  mapSpace,
  type MapSpace,
  tileOptions,
  toLatLng,
  toLeafletZoom,
  toPixel,
  zoomRange,
} from './mapCoords'
import { QuietTileLayer } from './quietTileLayer'

/** Where the map opens: a point in base-image pixels and a zoom relative to the native size. */
export interface MapFocus {
  x: number
  y: number
  zoom?: number
}

export interface MapCanvasProps {
  map: MapView
  /** The floor shown instead of the base image; `null` shows the base. */
  floorId: string | null
  /** Overlays shown on top, by id. */
  overlayIds: ReadonlySet<string>
  /** Opens here (a deep-linked pin); otherwise at the map's default view, or fitted. */
  focus?: MapFocus | null
  /** The map region's accessible name. */
  label: string
  /**
   * Click on the map itself (not a pin), in base-image pixels (the editor adds pins this way). The
   * browser's event says which keys were held and whether it was part of a double click.
   */
  onMapClick?: (x: number, y: number, event: MouseEvent) => void
  /** Pins and other map children; rendered only once the map has an image. */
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

function InitialView({ space, focus, map }: { space: MapSpace; focus?: MapFocus | null; map: MapView }) {
  const leaflet = useMap()
  // Only when the map opens or the focus changes (a new deep link), never on refetches.
  const target = focus ? `${focus.x},${focus.y},${focus.zoom ?? ''}` : null
  useEffect(() => {
    const view = focus ?? map.defaultView
    if (view) {
      leaflet.setView(toLatLng(space, view.x, view.y), toLeafletZoom(space, view.zoom ?? 0))
    } else {
      leaflet.fitBounds(imageBounds(space))
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- see above
  }, [leaflet, target])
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
 * tiles, smaller ones whole. Remounted per map and base image, so coordinates never mix.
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
