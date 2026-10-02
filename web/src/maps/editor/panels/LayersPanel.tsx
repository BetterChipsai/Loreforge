import type { MapPanelProps } from './contracts'

/** Floors and overlays: add, upload images, rename, audience, default, opacity, order, delete. Placeholder: the map editor panels work replaces it. */
export function LayersPanel({ map }: MapPanelProps) {
  return <div data-map-id={map.id} />
}
