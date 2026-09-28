import { Castle } from 'lucide-react'

import { kindMeta } from '../meta'
import type { KindModule } from '../registry'
import { type SheetData, slotOf } from '../sheet'

/** The groups every site shows as tabs: the infobox, and the prompts that fit any site. */
const ALWAYS = ['quickFacts', 'common'] as const

/**
 * The editor's default tabs for a site (SPEC §6.3): the site type's option group picks its own
 * section group (a settlement's prompts for a village), and the rest sit under "More prompts".
 * An option group opens the section group with the same key; landmarks have none of their own.
 * Without a curated type (none, or a free "Other" value) every group is a tab. The DM group is
 * always a tab (the editor keeps DM-only groups). This only arranges the editor: players see
 * every group the DM fills in, whatever the type.
 */
export function sitePrimaryGroups(sheet: SheetData): readonly string[] | undefined {
  const value = slotOf(sheet, 'quickFacts', 'siteType')?.value as { key?: unknown } | undefined
  const key = value?.key
  if (typeof key !== 'string') return undefined
  const meta = kindMeta('site')
  const siteType = meta.groups
    .find((group) => group.key === 'quickFacts')
    ?.fields.find((field) => field.key === 'siteType')
  const optionGroup = siteType?.optionGroups?.find((group) => group.options.includes(key))
  if (!optionGroup) return undefined
  const own = meta.groups.some((group) => group.key === optionGroup.key && !group.dmOnly)
    ? [optionGroup.key]
    : []
  return [...ALWAYS, ...own]
}

/** Sites (SPEC §6.3). */
export const site: KindModule = {
  icon: Castle,
  infobox: 'quickFacts',
  primaryGroups: sitePrimaryGroups,
}
