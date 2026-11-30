import { createFileRoute } from '@tanstack/react-router'

import { mapSearchSchema } from '@/api/maps'
import { MapViewerPage } from '@/maps/viewer/MapViewerPage'

/**
 * A map (SPEC §8). `?pin=` centres and highlights a pin (deep links, "Show on map"); `?area=` fits
 * the map to an area and highlights it (ADR-135; a visible `?pin=` wins, a hidden or unknown area is
 * ignored); `?from=` is the map a drill-down came from, for the way back.
 */
export const Route = createFileRoute('/_app/maps/$mapId')({
  validateSearch: mapSearchSchema,
  component: function MapRoute() {
    const { mapId } = Route.useParams()
    const { pin, area, from } = Route.useSearch()
    return <MapViewerPage mapId={mapId} pin={pin ?? null} area={area ?? null} from={from ?? null} />
  },
})
