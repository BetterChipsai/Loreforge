import { useTranslation } from 'react-i18next'

import type { Audience } from '@/api/content'

/** Describes an audience in words: "DM only", "All players", "Mira and Tobin". */
export function useAudienceText(names: Map<string, string>): (audience: Audience) => string {
  const { t, i18n } = useTranslation()
  const list = new Intl.ListFormat(i18n.language, { style: 'long', type: 'conjunction' })
  return (audience) => {
    if (audience.kind === 'dm') return t('audience.dmOnly')
    if (audience.kind === 'allPlayers') return t('audience.allPlayers')
    return list.format(audience.players.map((id) => names.get(id) ?? t('audience.unknownPlayer')))
  }
}
