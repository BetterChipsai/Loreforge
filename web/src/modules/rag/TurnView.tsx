import { useTranslation } from 'react-i18next'

import type { RagTurn } from './api/client'
import { CitedText } from './CitedText'
import type { Say } from './commands'
import { NotInLibrary } from './NotInLibrary'
import { RollCard } from './RollCard'
import { SuggestionCard } from './SuggestionCard'

/** One answer of the library, by its mode: shared by the Ask tab and the Assistant's Sourcebooks cards. */
export function TurnView({
  turn,
  onSay,
  onViewEntry,
  busy,
}: {
  turn: RagTurn
  onSay: Say
  onViewEntry: (entityId: string) => void
  busy: boolean
}) {
  const { t } = useTranslation('rag')
  switch (turn.mode) {
    case 'answer':
      return turn.kind === 'notFound' ? (
        <NotInLibrary>
          <CitedText text={turn.text} sources={turn.sources} className="text-muted" />
        </NotInLibrary>
      ) : (
        <CitedText text={turn.text} sources={turn.sources} />
      )
    case 'suggestion':
      return (
        <div className="flex flex-col gap-3">
          {turn.kind === 'notFound' ? (
            <NotInLibrary>
              <p className="whitespace-pre-wrap text-muted">{turn.reply}</p>
            </NotInLibrary>
          ) : (
            <p className="whitespace-pre-wrap">{turn.reply}</p>
          )}
          {turn.suggestions.length > 0 ? (
            <ul aria-label={t('suggestion.list')} className="flex flex-col gap-2">
              {turn.suggestions.map((suggestion) => (
                <li key={suggestion.id}>
                  <SuggestionCard suggestion={suggestion} onView={onViewEntry} />
                </li>
              ))}
            </ul>
          ) : null}
          {turn.roll ? <RollCard roll={turn.roll} onSay={onSay} disabled={busy} /> : null}
        </div>
      )
    case 'roll':
      return <RollCard roll={turn} onSay={onSay} disabled={busy} />
  }
}
