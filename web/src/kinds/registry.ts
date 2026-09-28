import type { LucideIcon } from 'lucide-react'
import type { ReactNode } from 'react'

import type { PageView } from '@/api/content'

import { character } from './character'
import { generic } from './generic'
import type { PageKind } from './meta'
import { region } from './region'
import { sessionLog } from './sessionLog'
import type { SheetData } from './sheet'
import { site } from './site'

/**
 * What a kind adds to the shared sheet views (SPEC §5.1: "a matching frontend module registered
 * in a small registry"). Fields, groups, labels and relations come from the metadata; a module
 * only says what differs.
 */
export interface KindModule {
  icon: LucideIcon
  /** The group shown as the infobox beside the article (quick facts). */
  infobox?: string
  /** A line under the title in read mode (e.g. an epithet, or a session's number and date). */
  Subtitle?: (props: { page: PageView; sheet: SheetData }) => ReactNode
  /**
   * The groups the editor shows as tabs for this sheet; the rest sit under "More prompts" (SPEC
   * §6.3: the site type decides). `undefined` shows every group.
   */
  primaryGroups?: (sheet: SheetData) => readonly string[] | undefined
}

export const KIND_MODULES: Record<PageKind, KindModule> = {
  generic,
  character,
  region,
  site,
  sessionLog,
}

export function kindModule(kind: PageKind): KindModule {
  return KIND_MODULES[kind]
}
