import { useMemo } from 'react'
import { useTranslation } from 'react-i18next'

import type { PageKind, PanelGroup, RelationKind } from './meta'

/** i18next's `t` with keys built at run time (kind, group and field keys come from metadata). */
type Loose = (key: string, options?: Record<string, unknown>) => string

export interface KindText {
  kindName: (kind: PageKind) => string
  kindPlural: (kind: PageKind) => string
  group: (kind: PageKind, group: string) => string
  fieldLabel: (kind: PageKind, field: string) => string
  /** The guiding question of a prompt (rich-text fields), or an empty string. */
  fieldPrompt: (kind: PageKind, field: string) => string
  option: (kind: PageKind, field: string, option: string) => string
  optionGroup: (kind: PageKind, field: string, group: string) => string
  relation: (kind: RelationKind, direction: 'outgoing' | 'incoming') => string
  panelGroup: (group: PanelGroup) => string
  note: (key: string) => string
  resident: (kind: RelationKind) => string
}

/**
 * Labels for kinds, fields, options and relations. The keys come from `meta.gen.ts`, so they are
 * built at run time; `kinds/meta.test.ts` checks that every one exists in both languages.
 */
export function useKindText(): KindText {
  const { t } = useTranslation()
  return useMemo(() => {
    const loose = t as unknown as Loose
    return {
      kindName: (kind) => loose(`kinds:${kind}.name`),
      kindPlural: (kind) => loose(`kinds:${kind}.plural`),
      group: (kind, group) => loose(`kinds:${kind}.groups.${group}`),
      fieldLabel: (kind, field) => loose(`kinds:${kind}.fields.${field}.label`),
      fieldPrompt: (kind, field) => loose(`kinds:${kind}.fields.${field}.prompt`, { defaultValue: '' }),
      option: (kind, field, option) => loose(`kinds:${kind}.fields.${field}.options.${option}`),
      optionGroup: (kind, field, group) => loose(`kinds:${kind}.fields.${field}.optionGroups.${group}`),
      relation: (kind, direction) =>
        loose(`relations:kinds.${kind}.${direction === 'outgoing' ? 'forward' : 'inverse'}`),
      panelGroup: (group) => loose(`relations:panelGroups.${group}`),
      note: (key) => loose(`relations:notes.${key}`),
      resident: (kind) => loose(`relations:residentKinds.${kind}`),
    }
  }, [t])
}
