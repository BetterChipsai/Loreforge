import { queryOptions, type QueryClient } from '@tanstack/react-query'

import { z } from '@/lib/zod'

import { fetchClient, unwrap } from './client'
import { contentKeys } from './content'
import type { components } from './schema.gen'
import type { ViewerScope } from './viewer'

export type MapView = components['schemas']['MapView']
export type MapSummary = components['schemas']['MapSummaryView']
export type MapLink = components['schemas']['MapLinkView']
export type MapImage = components['schemas']['MapImageView']
export type MapScale = components['schemas']['MapScale']
export type MapViewport = components['schemas']['MapViewport']
export type MapDm = components['schemas']['MapDmView']
export type MapHidden = components['schemas']['MapHiddenView']
export type MapPartCreated = components['schemas']['MapPartCreated']
export type PendingImage = components['schemas']['PendingImageView']
export type LayerView = components['schemas']['LayerView']
export type LayerKind = components['schemas']['LayerKind']
export type PinGroupView = components['schemas']['PinGroupView']
export type PinView = components['schemas']['PinView']
export type PinLink = components['schemas']['PinLink']
export type PinIcon = components['schemas']['PinIcon']
export type PinColor = components['schemas']['PinColor']
export type PinPlacement = components['schemas']['PinPlacementView']
export type AreaView = components['schemas']['AreaView']
export type AreaDm = components['schemas']['AreaDmView']
export type AreaShape = components['schemas']['AreaShape']
export type MapPoint = components['schemas']['MapPoint']
export type AreaPlacement = components['schemas']['AreaPlacementView']
export type CreateMapRequest = components['schemas']['CreateMapRequest']
export type UpdateMapRequest = components['schemas']['UpdateMapRequest']
export type CreateLayerRequest = components['schemas']['CreateLayerRequest']
export type UpdateLayerRequest = components['schemas']['UpdateLayerRequest']
export type CreatePinGroupRequest = components['schemas']['CreatePinGroupRequest']
export type UpdatePinGroupRequest = components['schemas']['UpdatePinGroupRequest']
export type CreatePinRequest = components['schemas']['CreatePinRequest']
export type UpdatePinRequest = components['schemas']['UpdatePinRequest']
export type UpdatePinsRequest = components['schemas']['UpdatePinsRequest']
export type CreateAreaRequest = components['schemas']['CreateAreaRequest']
export type UpdateAreaRequest = components['schemas']['UpdateAreaRequest']
export type UpdateAreasRequest = components['schemas']['UpdateAreasRequest']

/**
 * Map queries (SPEC §8). Like content queries, keys start with `['v', viewer]` and requests carry
 * the same viewer's `X-View-As`, so one viewer's map is never shown to another.
 */
export const mapKeys = {
  list: (viewer: ViewerScope, universe: string) => ['v', viewer.key, 'maps', universe] as const,
  map: (viewer: ViewerScope, id: string) => ['v', viewer.key, 'map', id] as const,
}

/** The maps of a universe the viewer can see, by title. */
export const mapsQuery = (viewer: ViewerScope, universe: string) =>
  queryOptions({
    queryKey: mapKeys.list(viewer, universe),
    queryFn: () =>
      unwrap(
        fetchClient.GET('/api/v1/universes/{id}/maps', {
          params: { path: { id: universe } },
          headers: viewer.headers,
        }),
      ),
  })

/** One map with the layers, groups, pins and areas the viewer can see. */
export const mapQuery = (viewer: ViewerScope, id: string) =>
  queryOptions({
    queryKey: mapKeys.map(viewer, id),
    queryFn: () =>
      unwrap(fetchClient.GET('/api/v1/maps/{id}', { params: { path: { id } }, headers: viewer.headers })),
  })

/**
 * Where a map or layer image's files are served. Like asset files, the server answers 404 unless
 * the viewer can see the map (and layer) the image belongs to, so a URL reveals nothing.
 */
export function mapImageUrl(id: string, file: 'thumb' | 'image'): string {
  return `/api/v1/map-images/${id}/${file}`
}

/** Leaflet's tile URL template for a tiled image. */
export function mapTileTemplate(id: string): string {
  return `/api/v1/map-images/${id}/tiles/{z}/{x}/{y}`
}

/** Where a map link points: a pin or an area to show (SPEC §8 deep links), the map it came from. */
export interface MapSearch {
  pin?: string
  area?: string
  from?: string
}

/**
 * The map route's search (its `validateSearch`). The router keeps only the keys listed here: one
 * missing would silently drop from every link `mapHref` builds, such as "Show on map" (`?area=`).
 */
export const mapSearchSchema = z.object({
  pin: z.string().optional(),
  area: z.string().optional(),
  from: z.string().optional(),
})

/**
 * The map URL, optionally centred on a pin (`?pin=`) or fitted to an area (`?area=`, ADR-135), and
 * with the map a drill-down came from (`?from=`).
 */
export function mapHref(
  mapId: string,
  search: MapSearch = {},
): { to: '/maps/$mapId'; params: { mapId: string }; search: MapSearch } {
  return { to: '/maps/$mapId', params: { mapId }, search }
}

/**
 * Puts a map the DM's editor knows to be newer in the cache. A read under way began before it, so
 * its answer is older: it is cancelled rather than let land on top (TanStack keeps whatever comes
 * last). Cancelling first also makes this value the one a cancelled read goes back to.
 */
export function setMapData(
  queryClient: QueryClient,
  viewer: ViewerScope,
  id: string,
  update: MapView | ((current: MapView | undefined) => MapView | undefined),
): void {
  const key = mapKeys.map(viewer, id)
  void queryClient.cancelQueries({ queryKey: key, exact: true })
  queryClient.setQueryData<MapView>(key, update)
}

/**
 * After a DM's write: the reply is the map as the DM now sees it, so it replaces the DM's cached
 * copy; everything else derived from maps (lists, pages' "On maps", the map as a player sees it
 * for "view as player") is refetched.
 */
export function mapChanged(queryClient: QueryClient, viewer: ViewerScope, map?: MapView): void {
  if (map) setMapData(queryClient, viewer, map.id, map)
  void queryClient.invalidateQueries({
    queryKey: contentKeys.all,
    predicate: (query) =>
      !map || query.queryKey[1] !== viewer.key || query.queryKey[2] !== 'map' || query.queryKey[3] !== map.id,
  })
}

function form(file: File): { body: { file: string }; bodySerializer: () => FormData } {
  return {
    // The generated type describes the form field; the request sends the file itself.
    body: { file: '' },
    bodySerializer: () => {
      const data = new FormData()
      data.append('file', file, file.name)
      return data
    },
  }
}

// DM writes. Each answers with the map as the DM sees it (creations also with the new part's id).

export const createMap = (body: CreateMapRequest) => unwrap(fetchClient.POST('/api/v1/maps', { body }))

export const updateMap = (id: string, body: UpdateMapRequest) =>
  unwrap(fetchClient.PATCH('/api/v1/maps/{id}', { params: { path: { id } }, body }))

export const deleteMap = (id: string) =>
  unwrap(fetchClient.DELETE('/api/v1/maps/{id}', { params: { path: { id } } }))

/** Starts processing a new base image; the map keeps its old one until the new one is ready. */
export const uploadMapImage = (id: string, file: File) =>
  unwrap(fetchClient.PUT('/api/v1/maps/{id}/image', { params: { path: { id } }, ...form(file) }))

export const uploadLayerImage = (id: string, file: File) =>
  unwrap(fetchClient.PUT('/api/v1/map-layers/{id}/image', { params: { path: { id } }, ...form(file) }))

export const createLayer = (mapId: string, body: CreateLayerRequest) =>
  unwrap(fetchClient.POST('/api/v1/maps/{id}/layers', { params: { path: { id: mapId } }, body }))

export const updateLayer = (id: string, body: UpdateLayerRequest) =>
  unwrap(fetchClient.PATCH('/api/v1/map-layers/{id}', { params: { path: { id } }, body }))

export const deleteLayer = (id: string) =>
  unwrap(fetchClient.DELETE('/api/v1/map-layers/{id}', { params: { path: { id } } }))

export const orderLayers = (mapId: string, ids: string[]) =>
  unwrap(
    fetchClient.PUT('/api/v1/maps/{id}/layers/order', { params: { path: { id: mapId } }, body: { ids } }),
  )

export const createPinGroup = (mapId: string, body: CreatePinGroupRequest) =>
  unwrap(fetchClient.POST('/api/v1/maps/{id}/groups', { params: { path: { id: mapId } }, body }))

export const updatePinGroup = (id: string, body: UpdatePinGroupRequest) =>
  unwrap(fetchClient.PATCH('/api/v1/pin-groups/{id}', { params: { path: { id } }, body }))

export const deletePinGroup = (id: string) =>
  unwrap(fetchClient.DELETE('/api/v1/pin-groups/{id}', { params: { path: { id } } }))

export const orderPinGroups = (mapId: string, ids: string[]) =>
  unwrap(
    fetchClient.PUT('/api/v1/maps/{id}/groups/order', { params: { path: { id: mapId } }, body: { ids } }),
  )

export const createPin = (mapId: string, body: CreatePinRequest) =>
  unwrap(fetchClient.POST('/api/v1/maps/{id}/pins', { params: { path: { id: mapId } }, body }))

/** Changes many pins at once: their group, their audience (bulk reveal), or both. */
export const updatePins = (mapId: string, body: UpdatePinsRequest) =>
  unwrap(fetchClient.PATCH('/api/v1/maps/{id}/pins', { params: { path: { id: mapId } }, body }))

export const updatePin = (id: string, body: UpdatePinRequest) =>
  unwrap(fetchClient.PATCH('/api/v1/pins/{id}', { params: { path: { id } }, body }))

export const deletePin = (id: string) =>
  unwrap(fetchClient.DELETE('/api/v1/pins/{id}', { params: { path: { id } } }))

/** Adds an area: a polygon, a rectangle or a circle in base-image pixels (ADR-134). */
export const createArea = (mapId: string, body: CreateAreaRequest) =>
  unwrap(fetchClient.POST('/api/v1/maps/{id}/areas', { params: { path: { id: mapId } }, body }))

/** Changes many areas at once: their group, their audience (bulk reveal), or both. */
export const updateAreas = (mapId: string, body: UpdateAreasRequest) =>
  unwrap(fetchClient.PATCH('/api/v1/maps/{id}/areas', { params: { path: { id: mapId } }, body }))

/** Changes an area; a shape replaces the whole shape. */
export const updateArea = (id: string, body: UpdateAreaRequest) =>
  unwrap(fetchClient.PATCH('/api/v1/areas/{id}', { params: { path: { id } }, body }))

export const deleteArea = (id: string) =>
  unwrap(fetchClient.DELETE('/api/v1/areas/{id}', { params: { path: { id } } }))
