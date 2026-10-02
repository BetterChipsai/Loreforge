import { createFileRoute } from '@tanstack/react-router'
import { z } from 'zod'

import { MapViewerPage } from '@/maps/viewer/MapViewerPage'

/**
 * A map (SPEC §8). `?pin=` centres and highlights a pin (deep links, "Show on map"); `?from=` is
 * the map a drill-down came from, for the way back.
 */
export const Route = createFileRoute('/_app/maps/$mapId')({
  validateSearch: z.object({ pin: z.string().optional(), from: z.string().optional() }),
  component: function MapRoute() {
    const { mapId } = Route.useParams()
    const { pin, from } = Route.useSearch()
    return <MapViewerPage mapId={mapId} pin={pin ?? null} from={from ?? null} />
  },
})
