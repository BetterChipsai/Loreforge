import { ScrollText } from 'lucide-react'

import type { KindModule } from '../registry'
import { SessionSubtitle } from './Subtitle'

/** Session logs (SPEC §6.4). The "session" group (number, dates, who was there) is the infobox. */
export const sessionLog: KindModule = {
  icon: ScrollText,
  infobox: 'session',
  Subtitle: SessionSubtitle,
}
