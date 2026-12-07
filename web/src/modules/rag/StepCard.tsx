import { useNavigate } from '@tanstack/react-router'
import { Component, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'

import { EntityCard } from './EntityCard'
import { LookupAnswer } from './LookupPanel'
import type { LookupTarget } from './LookupPanel'
import { parseCard } from './parseCard'
import { TurnView } from './TurnView'
import type { RagStepCardProps } from './index'

/** Renders nothing when what is inside throws: a card is never worth the whole thread. */
class Quiet extends Component<{ children: ReactNode }, { failed: boolean }> {
  override state = { failed: false }
  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true }
  }
  override render(): ReactNode {
    return this.state.failed ? null : this.props.children
  }
}

/** The result of a Sourcebooks tool call in the Assistant's thread (ADR-154). */
export default function StepCard(props: RagStepCardProps): ReactNode {
  return (
    <Quiet>
      <Inner {...props} />
    </Quiet>
  )
}

function Inner({ step, onSay, busy = false }: RagStepCardProps): ReactNode {
  const { t } = useTranslation('rag')
  const navigate = useNavigate()
  const parsed = parseCard(step.tool, (step as { card?: unknown }).card)
  if (!parsed) return null

  const view = (id: string) => void navigate({ to: '/sourcebooks', search: { entity: id } })
  const target = (to: LookupTarget) =>
    void navigate({ to: '/sourcebooks', search: to.kind === 'entity' ? { entity: to.id } : { q: to.q } })

  let body: ReactNode
  switch (parsed.kind) {
    case 'turn':
      body = (
        <TurnView
          turn={parsed.turn}
          onSay={(message) => onSay?.(message)}
          onViewEntry={view}
          busy={busy || !onSay}
        />
      )
      break
    case 'lookup':
      body = <LookupAnswer lookup={parsed.lookup} onTarget={target} />
      break
    case 'entity':
      body = (
        <div className="flex flex-col gap-2">
          <EntityCard
            entity={parsed.entity.entity}
            text={parsed.entity.text}
            citation={parsed.entity.citation}
          />
          <button
            type="button"
            className="self-start text-sm text-verdigris underline underline-offset-4"
            onClick={() => view(parsed.entity.entity.id)}
          >
            {t('suggestion.view')}
          </button>
        </div>
      )
      break
  }
  return (
    <section aria-label={t('chatCard.label')} className="flex max-w-[85%] min-w-0 flex-col gap-2">
      {body}
    </section>
  )
}
