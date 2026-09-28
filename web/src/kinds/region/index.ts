import { Mountain } from 'lucide-react'

import type { KindModule } from '../registry'
import { RegionSubtitle } from './Subtitle'

/**
 * Regions (SPEC §6.2). Quick facts are the infobox; every section group is a tab, since no region
 * type rules a group out (a forest can have a government, a kingdom has fauna).
 */
export const region: KindModule = {
  icon: Mountain,
  infobox: 'quickFacts',
  Subtitle: RegionSubtitle,
}
