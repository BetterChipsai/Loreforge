import { createFileRoute } from '@tanstack/react-router'

import { MapsIndexPage } from '@/maps/viewer/MapsIndexPage'

/** The maps of the current universe (SPEC §8, §10: the sidebar's maps list leads here). */
export const Route = createFileRoute('/_app/maps/')({
  component: MapsIndexPage,
})
