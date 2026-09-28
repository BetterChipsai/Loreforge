import { FileText } from 'lucide-react'

import type { KindModule } from '../registry'

/** Generic articles (SPEC §6.5): title, summary, body, tags and parent; no sheet. */
export const generic: KindModule = {
  icon: FileText,
}
