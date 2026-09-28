import { UserRound } from 'lucide-react'

import type { KindModule } from '../registry'
import { CharacterSubtitle } from './Subtitle'

/**
 * Characters (SPEC §6.1). Quick facts are the infobox; every group is a tab, and Divine explains
 * its condition there. The epithet and pronunciation read under the title.
 */
export const character: KindModule = {
  icon: UserRound,
  infobox: 'quickFacts',
  Subtitle: CharacterSubtitle,
}
