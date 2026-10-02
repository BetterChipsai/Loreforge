import type { StillHiddenPanelProps } from './contracts'

/** The per-map "Still hidden" list with one-click reveals. Placeholder: the map editor panels work replaces it. */
export function StillHiddenPanel({ map }: StillHiddenPanelProps) {
  return <div data-map-id={map.id} />
}
