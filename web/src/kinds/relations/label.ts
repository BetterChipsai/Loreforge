import { useTranslation } from 'react-i18next'

import type { RelationView } from '@/api/relations'

import { useKindText } from '../text'

/** How a relation reads from this page: its custom label, or the catalogue's label. */
export function useRelationLabel() {
  const { t } = useTranslation()
  const text = useKindText()
  return (relation: RelationView) =>
    relation.kind === 'custom'
      ? (relation.label ?? t('relation.customKind'))
      : text.relation(relation.kind, relation.direction)
}
