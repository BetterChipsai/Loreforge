import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Eye } from 'lucide-react'
import { type FormEvent, type RefObject, useEffect, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { contentChanged, contentKeys, type PageView } from '@/api/content'
import {
  type CheckSuggestions,
  type KnowledgeSuggestion,
  revealKnowledge,
  SKILLS,
  type Skill,
  suggestChecks,
  suggestKnowledge,
} from '@/api/suggestions'
import type { User } from '@/api/users'
import type { ViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { currentLanguage } from '@/i18n'
import { useErrorMessage } from '@/lib/errors'

import type { CapturedSelection, SuggestionMode } from './selection'

/** What a checks suggestion was asked for. */
interface AskedFor {
  selection: string
  playerId: string
  approach: string
}

const CONTROL = 'rounded-sm border border-control-border bg-surface px-2 text-sm font-normal'
const ABILITIES: readonly Skill[] = [
  'strength',
  'dexterity',
  'constitution',
  'intelligence',
  'wisdom',
  'charisma',
]

/**
 * DM suggestions for a highlighted passage (ADR-156): the checks that fit how a player tries to
 * learn it, or, after the roll, what they learn. The DM edits that text and reveals it to the player
 * as a block only they see, right after the passage.
 */
export function SuggestionDialog({
  page,
  scope,
  start,
  mode: initialMode,
  players,
  playerId: initialPlayer,
  onPlayer,
  onClose,
  onRevealed,
  returnFocusTo,
}: {
  page: PageView
  scope: ViewerScope
  start: CapturedSelection
  mode: SuggestionMode
  players: User[]
  /** The player asked about last, so the next highlight starts with them. */
  playerId?: string | undefined
  onPlayer?: (playerId: string) => void
  onClose: () => void
  onRevealed: (playerName: string) => void
  returnFocusTo?: RefObject<HTMLElement | null>
}) {
  const { t } = useTranslation('suggestions')
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const ids = useId()
  const active = players.filter((player) => player.active)
  const [mode, setMode] = useState<SuggestionMode>(initialMode)
  const [passage, setPassage] = useState(start.text)
  const [playerId, setPlayerId] = useState(
    active.find((player) => player.id === initialPlayer)?.id ?? active[0]?.id ?? '',
  )
  const [approach, setApproach] = useState('')
  const [skill, setSkill] = useState<Skill>('investigation')
  const [roll, setRoll] = useState('')
  const [checks, setChecks] = useState<CheckSuggestions | null>(null)
  // What the shown checks were asked for: their DC steps go with a roll only while that still holds.
  const [checksFor, setChecksFor] = useState<AskedFor | null>(null)
  const [knowledge, setKnowledge] = useState<KnowledgeSuggestion | null>(null)
  const [text, setText] = useState('')
  const [label, setLabel] = useState('')
  const rollInput = useRef<HTMLInputElement>(null)
  const knowledgeHeading = useRef<HTMLHeadingElement>(null)
  const checksHeading = useRef<HTMLHeadingElement>(null)
  const abort = useRef<AbortController | null>(null)

  // Closing the dialog drops a suggestion still being written, which frees the model.
  useEffect(() => () => abort.current?.abort(), [])

  const player = active.find((candidate) => candidate.id === playerId)
  const playerName = player?.displayName ?? ''
  const skillName = (key: Skill) => t(`skills.${key}`)
  const rollValue = Number.parseInt(roll, 10)
  const rollValid = /^-?\d+$/.test(roll.trim()) && rollValue >= -10 && rollValue <= 60

  const signal = () => {
    abort.current?.abort()
    abort.current = new AbortController()
    return abort.current.signal
  }
  const base = () => ({
    pageId: page.id,
    playerId,
    selection: passage,
    approach,
    language: currentLanguage(),
  })

  // The DC steps the DM was shown for the rolled skill, for this passage, player and approach.
  const shownSteps = () => {
    const same =
      checksFor?.selection === passage && checksFor.playerId === playerId && checksFor.approach === approach
    return same ? checks?.checks.find((check) => check.skill === skill)?.steps : undefined
  }

  const suggestChecksMutation = useMutation({
    mutationFn: (body: ReturnType<typeof base>) => suggestChecks(body, signal()),
    onSuccess: (view, body) => {
      setChecks(view)
      setChecksFor({ selection: body.selection, playerId: body.playerId, approach: body.approach })
      requestAnimationFrame(() => checksHeading.current?.focus())
    },
  })
  const suggestKnowledgeMutation = useMutation({
    mutationFn: () => {
      const steps = shownSteps()
      return suggestKnowledge({ ...base(), skill, roll: rollValue, ...(steps ? { steps } : {}) }, signal())
    },
    onSuccess: (view) => {
      setKnowledge(view)
      setText(view.text)
      setLabel(t('dialog.labelDefault', { skill: skillName(skill), roll: rollValue }))
      requestAnimationFrame(() => knowledgeHeading.current?.focus())
    },
  })
  const reveal = useMutation({
    mutationFn: () =>
      revealKnowledge({
        pageId: page.id,
        playerId,
        text,
        label,
        selection: passage,
        ...(start.blockIndex !== undefined && passage === start.text ? { blockIndex: start.blockIndex } : {}),
      }),
    // The reply is the page as the DM sees it: cached under the view the reveal was sent from.
    onMutate: () => ({ key: contentKeys.page(scope, page.id) }),
    onSuccess: (view, _variables, context) => {
      queryClient.setQueryData(context.key, view)
      onRevealed(playerName)
    },
    onSettled: () => contentChanged(queryClient),
  })

  const pending = suggestChecksMutation.isPending || suggestKnowledgeMutation.isPending
  const error = suggestChecksMutation.error ?? suggestKnowledgeMutation.error
  const canAsk = Boolean(player) && passage.trim() !== '' && (mode === 'checks' || rollValid) && !pending

  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (!canAsk) return
    onPlayer?.(playerId)
    suggestChecksMutation.reset()
    suggestKnowledgeMutation.reset()
    reveal.reset()
    if (mode === 'checks') suggestChecksMutation.mutate(base())
    else suggestKnowledgeMutation.mutate()
  }

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent
        title={mode === 'checks' ? t('dialog.checksTitle') : t('dialog.knowledgeTitle')}
        {...(returnFocusTo ? { returnFocusTo } : {})}
      >
        <div className="flex max-h-[72vh] flex-col gap-5 overflow-y-auto pr-1">
          <form onSubmit={submit} className="flex flex-col gap-4" noValidate>
            <fieldset className="flex flex-col gap-1.5">
              <legend className="mb-1.5 text-sm font-medium">{t('dialog.mode')}</legend>
              <div className="flex flex-wrap gap-4 text-sm">
                {(['checks', 'knowledge'] as const).map((option) => (
                  <label key={option} className="inline-flex items-center gap-2">
                    <input
                      type="radio"
                      name={`${ids}-mode`}
                      value={option}
                      checked={mode === option}
                      onChange={() => setMode(option)}
                    />
                    {option === 'checks' ? t('dialog.modeChecks') : t('dialog.modeKnowledge')}
                  </label>
                ))}
              </div>
            </fieldset>

            <Field label={t('dialog.passage')} hint={t('dialog.passageHint')}>
              <textarea
                className={`${CONTROL} min-h-20 py-1.5`}
                maxLength={4000}
                value={passage}
                onChange={(event) => setPassage(event.target.value)}
              />
            </Field>

            {active.length === 0 ? (
              <Alert tone="info">{t('dialog.noPlayers')}</Alert>
            ) : (
              <label className="flex flex-col gap-1 text-sm font-medium">
                {t('dialog.player')}
                <select
                  className={`${CONTROL} h-10`}
                  value={playerId}
                  onChange={(event) => setPlayerId(event.target.value)}
                >
                  {active.map((candidate) => (
                    <option key={candidate.id} value={candidate.id}>
                      {candidate.displayName}
                    </option>
                  ))}
                </select>
              </label>
            )}

            <Field label={t('dialog.approach')} hint={t('dialog.approachHint')}>
              <textarea
                className={`${CONTROL} min-h-16 py-1.5`}
                maxLength={1000}
                value={approach}
                onChange={(event) => setApproach(event.target.value)}
              />
            </Field>

            {mode === 'knowledge' ? (
              <div className="flex flex-wrap gap-3">
                <label className="flex min-w-48 flex-1 flex-col gap-1 text-sm font-medium">
                  {t('dialog.skill')}
                  <select
                    className={`${CONTROL} h-10`}
                    value={skill}
                    onChange={(event) => setSkill(event.target.value as Skill)}
                  >
                    <optgroup label={t('skillGroups.skills')}>
                      {SKILLS.filter((key) => !ABILITIES.includes(key)).map((key) => (
                        <option key={key} value={key}>
                          {skillName(key)}
                        </option>
                      ))}
                    </optgroup>
                    <optgroup label={t('skillGroups.abilities')}>
                      {ABILITIES.map((key) => (
                        <option key={key} value={key}>
                          {skillName(key)}
                        </option>
                      ))}
                    </optgroup>
                  </select>
                </label>
                <label className="flex w-32 flex-col gap-1 text-sm font-medium">
                  {t('dialog.roll')}
                  <input
                    ref={rollInput}
                    className={`${CONTROL} h-10`}
                    type="number"
                    inputMode="numeric"
                    min={-10}
                    max={60}
                    step={1}
                    value={roll}
                    aria-invalid={roll !== '' && !rollValid ? true : undefined}
                    onChange={(event) => setRoll(event.target.value)}
                  />
                </label>
              </div>
            ) : null}

            {error ? <Alert tone="error">{toMessage(error).message}</Alert> : null}
            <div className="flex flex-wrap items-center gap-3">
              <Button type="submit" variant="primary" disabled={!canAsk}>
                {(mode === 'checks' ? checks : knowledge) ? t('dialog.again') : t('dialog.suggest')}
              </Button>
              {pending ? (
                <p role="status" className="text-sm text-muted">
                  {t('dialog.thinking')}
                </p>
              ) : null}
            </div>
          </form>

          {checks ? (
            <section
              aria-labelledby={`${ids}-checks`}
              className="flex flex-col gap-3 border-t border-line pt-4"
            >
              <h3
                id={`${ids}-checks`}
                ref={checksHeading}
                tabIndex={-1}
                className="font-serif text-lg font-semibold focus:outline-none"
              >
                {t('dialog.checksResult')}
              </h3>
              {!checks.playerCanSeePage ? (
                <Alert tone="info">{t('dialog.cantSee', { name: playerName })}</Alert>
              ) : null}
              <ol className="flex flex-col gap-3">
                {checks.checks.map((check) => (
                  <li key={check.skill} className="flex flex-col gap-2 rounded-sm border border-line p-3">
                    <div className="flex flex-wrap items-baseline justify-between gap-2">
                      <p className="font-medium">{skillName(check.skill)}</p>
                      <Button
                        size="sm"
                        variant="secondary"
                        aria-label={t('dialog.useRollLabel', { skill: skillName(check.skill) })}
                        onClick={() => {
                          setSkill(check.skill)
                          setMode('knowledge')
                          requestAnimationFrame(() => rollInput.current?.focus())
                        }}
                      >
                        {t('dialog.useRoll')}
                      </Button>
                    </div>
                    {check.why ? <p className="text-sm text-muted">{check.why}</p> : null}
                    <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-sm">
                      {check.steps.map((step) => (
                        <div key={step.dc} className="contents">
                          <dt className="font-medium whitespace-nowrap">{t('dialog.dc', { dc: step.dc })}</dt>
                          <dd>{step.learns}</dd>
                        </div>
                      ))}
                    </dl>
                  </li>
                ))}
              </ol>
            </section>
          ) : null}

          {mode === 'knowledge' && knowledge ? (
            <section
              aria-labelledby={`${ids}-knowledge`}
              className="flex flex-col gap-3 border-t border-line pt-4"
            >
              <h3
                id={`${ids}-knowledge`}
                ref={knowledgeHeading}
                tabIndex={-1}
                className="font-serif text-lg font-semibold focus:outline-none"
              >
                {t('dialog.knowledgeResult', { name: playerName })}
              </h3>
              {!knowledge.playerCanSeePage ? (
                <Alert tone="info">{t('dialog.cantSee', { name: playerName })}</Alert>
              ) : null}
              <textarea
                className={`${CONTROL} min-h-36 py-1.5 font-serif text-read`}
                maxLength={4000}
                value={text}
                aria-labelledby={`${ids}-knowledge`}
                aria-describedby={`${ids}-knowledge-hint`}
                onChange={(event) => setText(event.target.value)}
              />
              <p id={`${ids}-knowledge-hint`} className="-mt-1 text-sm text-muted">
                {t('dialog.knowledgeHint')}
              </p>
              {knowledge.note ? (
                <p className="text-sm text-muted">{t('dialog.note', { note: knowledge.note })}</p>
              ) : null}
              <label className="flex flex-col gap-1 text-sm font-medium">
                {t('dialog.label')}
                <input
                  className={`${CONTROL} h-10`}
                  maxLength={100}
                  value={label}
                  onChange={(event) => setLabel(event.target.value)}
                />
              </label>
              {reveal.error ? <Alert tone="error">{toMessage(reveal.error).message}</Alert> : null}
              <div>
                <Button
                  variant="primary"
                  disabled={!knowledge.playerCanSeePage || text.trim() === '' || reveal.isPending || !player}
                  onClick={() => reveal.mutate()}
                >
                  <Eye aria-hidden />
                  {t('dialog.reveal', { name: playerName })}
                </Button>
              </div>
            </section>
          ) : null}
        </div>
      </DialogContent>
    </Dialog>
  )
}
