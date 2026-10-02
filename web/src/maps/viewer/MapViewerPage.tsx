/** A map for any viewer. Placeholder: the map viewer work replaces it. */
export function MapViewerPage({ mapId }: { mapId: string; pin: string | null; from: string | null }) {
  return <div data-map-id={mapId} />
}
