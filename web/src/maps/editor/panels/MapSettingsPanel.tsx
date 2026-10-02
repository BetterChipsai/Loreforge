import type { MapSettingsPanelProps } from './contracts'

/** Title, description, base label, depicted page, scale, default view, audience and deletion. Placeholder: the map editor panels work replaces it. */
export function MapSettingsPanel({ map }: MapSettingsPanelProps) {
  return <div data-map-id={map.id} />
}
