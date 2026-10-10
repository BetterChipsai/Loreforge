import { Dices } from 'lucide-react'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/cn'

import { entitySourceUrl, type RagRoll, type RagRollOutcome, type RagRollRow } from './api/client'
import { pickCommand, ROLL_AGAIN, type Say } from './commands'
import { SourceImage } from './SourceImage'

/** For these, the page itself is the only faithful text, so it is shown right away. */
const PAGE_FIRST: readonly RagRollOutcome[] = ['unreliableText', 'missing', 'refused']
/** These don't roll, so "roll again" makes no sense. */
const NO_REROLL: readonly RagRollOutcome[] = ['refused', 'notRolled', 'clarify', 'notFound']

/** A roll on a table, or the service's question back about which table, as the service gave it. */
export function RollCard({
  roll,
  onSay,
  disabled = false,
}: {
  roll: RagRoll
  onSay: Say
  disabled?: boolean
}) {
  const { t } = useTranslation('rag')
  const [showPage, setShowPage] = useState(PAGE_FIRST.includes(roll.outcome))
  const canRollAgain = !!roll.source && roll.valueSource === 'rng' && !NO_REROLL.includes(roll.outcome)
  const hit = roll.outcome === 'hit'
  const tableRows = !hit && roll.rows.length > 0
  // A refused table is shown instead of rolled: open, unless it is a long one nobody asked a row of.
  const rowsOpen =
    roll.outcome !== 'refused' ||
    roll.status === 'die_conflict' ||
    roll.rows.length <= 30 ||
    roll.rows.some((row) => row.match)

  return (
    <section
      aria-label={roll.table ? t('roll.labelNamed', { name: roll.table.name }) : t('roll.label')}
      className="flex flex-col gap-3 rounded-sm border border-line bg-surface p-3"
    >
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <Badge tone={hit ? 'strong' : 'neutral'}>{t(`roll.outcomes.${roll.outcome}`)}</Badge>
        {roll.table ? <span className="font-medium">{roll.table.name}</span> : null}
        {roll.table ? <span className="font-mono text-xs text-muted">{roll.table.citation}</span> : null}
      </div>
      {roll.lead ? <p className="text-sm whitespace-pre-wrap text-muted">{roll.lead}</p> : null}
      {roll.message ? <p className="whitespace-pre-wrap">{roll.message}</p> : null}

      {hit ? (
        <div className="flex flex-col gap-2">
          <p className="flex flex-wrap items-baseline gap-x-3 gap-y-1">
            <span className="font-mono text-2xl font-semibold">{roll.value ?? '–'}</span>
            {roll.dice ? (
              <span className="text-sm text-muted">{t('roll.dice', { dice: roll.dice })}</span>
            ) : null}
            {roll.valueSource === 'user' ? <Badge tone="muted">{t('roll.byYou')}</Badge> : null}
          </p>
          {roll.rows.length > 0 ? <Rows rows={roll.rows} /> : null}
        </div>
      ) : null}
      {roll.caveat ? <p className="text-sm whitespace-pre-wrap text-muted">{roll.caveat}</p> : null}

      {roll.outcome === 'clarify' && roll.options.length > 0 ? (
        <div className="flex flex-col gap-2">
          <h4 className="text-sm font-medium">{t('roll.pick')}</h4>
          <ul className="flex flex-col gap-2">
            {roll.options.map((option, index) => (
              <li key={`${option.id}-${index}`}>
                <button
                  type="button"
                  disabled={disabled || !option.rollable}
                  onClick={() => onSay(pickCommand(roll, index), t('roll.picked', { name: option.name }))}
                  className="flex w-full flex-col items-start gap-1 rounded-sm border border-control-border bg-surface px-3 py-2 text-left hover:bg-bg disabled:cursor-not-allowed disabled:opacity-60"
                >
                  <span className="flex flex-wrap items-baseline gap-x-2">
                    <span className="font-medium">
                      {index + 1}. {option.name}
                    </span>
                    <span className="font-mono text-xs text-muted">{option.citation}</span>
                  </span>
                  {option.preview ? (
                    <span className="text-sm text-muted italic">{option.preview}</span>
                  ) : null}
                  <span className="flex flex-wrap items-center gap-1.5 text-sm">
                    {option.rollable ? (
                      <Badge tone="muted">
                        {option.die ? t('roll.die', { die: option.die }) : t('roll.noDie')}
                      </Badge>
                    ) : (
                      <Badge>{t('roll.cantRoll')}</Badge>
                    )}
                    {option.note ? <span className="text-muted">{option.note}</span> : null}
                  </span>
                </button>
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      {tableRows ? (
        <details open={rowsOpen} className="text-sm">
          <summary className="cursor-pointer text-muted">
            {roll.outcome === 'unreliableText'
              ? t('roll.unreliableRows')
              : t('roll.rows', { count: roll.rows.length })}
          </summary>
          <div className="mt-2">
            <Rows rows={roll.rows} />
          </div>
        </details>
      ) : null}

      {roll.excluded.length > 0 ? (
        <div className="flex flex-col gap-1 text-sm">
          <h4 className="font-medium">{t('roll.excluded')}</h4>
          <ul className="flex flex-col gap-1">
            {roll.excluded.map((excluded, index) => (
              <li key={`${excluded.id}-${index}`}>
                <span className="font-medium">{excluded.name}</span>{' '}
                <span className="font-mono text-xs text-muted">{excluded.citation}</span>
                <span className="block text-muted">{excluded.why}</span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      {roll.source || canRollAgain || roll.alternatives.length > 0 ? (
        <div className="flex flex-wrap gap-2">
          {roll.source ? (
            <Button size="sm" aria-expanded={showPage} onClick={() => setShowPage((shown) => !shown)}>
              {showPage ? t('roll.hideSource') : t('roll.showSource')}
            </Button>
          ) : null}
          {canRollAgain ? (
            <Button size="sm" disabled={disabled} onClick={() => onSay(ROLL_AGAIN, t('roll.again'))}>
              <Dices aria-hidden />
              {t('roll.again')}
            </Button>
          ) : null}
          {roll.alternatives.map((alternative) => (
            <Button
              key={`${alternative.card}-${alternative.id}`}
              size="sm"
              disabled={disabled}
              onClick={() => onSay(alternative.say, t('roll.alternative', { name: alternative.name }))}
            >
              {t('roll.alternative', { name: alternative.name })}
            </Button>
          ))}
        </div>
      ) : null}
      {roll.source && showPage ? (
        <SourceImage
          key={`${roll.source.entityId}-${roll.source.page ?? ''}`}
          src={entitySourceUrl(roll.source.entityId, roll.source.page)}
          alt={roll.table ? t('roll.sourceAlt', { name: roll.table.name }) : t('roll.sourceAltUnnamed')}
        />
      ) : null}
    </section>
  )
}

/** A table's rows as printed; the one the roll landed on is marked in words, not only by weight. */
function Rows({ rows }: { rows: readonly RagRollRow[] }) {
  const { t } = useTranslation('rag')
  return (
    <ol className="divide-y divide-line border-y border-line">
      {rows.map((row, index) => (
        <li
          key={`${row.lo}-${row.hi}-${index}`}
          className={cn('flex flex-wrap items-baseline gap-x-3 gap-y-1 py-1.5', row.match && 'font-medium')}
        >
          <span className="w-14 shrink-0 font-mono text-sm">{row.key}</span>
          <span className="min-w-0 flex-1 whitespace-pre-wrap">{row.text}</span>
          {row.match ? <Badge tone="strong">{t('roll.landed')}</Badge> : null}
          {row.page ? (
            <span className="text-xs text-muted">{t('citation.pages', { pages: String(row.page) })}</span>
          ) : null}
        </li>
      ))}
    </ol>
  )
}
