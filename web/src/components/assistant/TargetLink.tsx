import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'

import type { ChatStep } from '@/api/assistant'

export type TargetRef = NonNullable<ChatStep['link']>

/** A link to the page or map the server said the viewer can open now. */
export function TargetLink({ link, children }: { link: TargetRef; children: ReactNode }) {
  return link.kind === 'page' ? (
    <Link to="/p/$pageId/{-$slug}" params={{ pageId: link.id }} className="underline">
      {children}
    </Link>
  ) : (
    <Link to="/maps/$mapId" params={{ mapId: link.id }} className="underline">
      {children}
    </Link>
  )
}
