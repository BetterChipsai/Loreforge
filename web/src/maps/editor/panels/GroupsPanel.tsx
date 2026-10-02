import type { MapPanelProps } from './contracts'

/** Pin groups: add, name, colour, icon, audience, default, order, delete. Placeholder: the map editor panels work replaces it. */
export function GroupsPanel({ map }: MapPanelProps) {
  return <div data-map-id={map.id} />
}
