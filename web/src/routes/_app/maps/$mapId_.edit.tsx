import { createFileRoute, redirect } from '@tanstack/react-router'

import { MapEditorPage } from '@/maps/editor/MapEditorPage'

/** The map editor (DM only; a convenience check, the server enforces it). */
export const Route = createFileRoute('/_app/maps/$mapId_/edit')({
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: function MapEditRoute() {
    const { mapId } = Route.useParams()
    return <MapEditorPage mapId={mapId} />
  },
})
