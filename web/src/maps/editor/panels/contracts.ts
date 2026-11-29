import type { MapView, MapViewport } from '@/api/maps'

/**
 * What every editor panel gets from the map editor page. Panels send their own writes (each reply
 * is the map as the DM now sees it) and hand the reply to `onChanged`, which updates the cache.
 */
export interface MapPanelProps {
  map: MapView
  onChanged: (map: MapView) => void
}

export interface MapSettingsPanelProps extends MapPanelProps {
  /** The canvas's current view in base-image pixels, for "Use the current view"; `null` without an image. */
  currentView: () => MapViewport | null
}

export interface StillHiddenPanelProps extends MapPanelProps {
  /** Selects a pin on the canvas (and opens its side panel). */
  onSelectPin: (pinId: string) => void
  /** Selects an area on the canvas, fitted into view (and opens its side panel). */
  onSelectArea: (areaId: string) => void
}
