import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Pencil, Plus, Trash2 } from 'lucide-react'
import { type RefObject, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type Audience, contentChanged, type PageView, pageHref } from '@/api/content'
import { deleteRelation, type RelationView, updateRelation } from '@/api/relations'
import type { User } from '@/api/users'
import { SealLabel } from '@/components/audience'
import { RevealActions } from '@/components/RevealActions'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { useErrorMessage } from '@/lib/errors'

import type { InWorldDate } from '../fields/values'
import { PANEL_GROUPS, relationMeta } from '../meta'
import { useKindText } from '../text'
import { AttitudeMeter } from './AttitudeMeter'
import { useRelationLabel } from './label'
import { RelationDialog, type RelationPreset } from './RelationDialog'

/**
 * The relations panel (SPEC §6.1 "Relationships"): every relation the viewer can see, grouped as
 * Family / Friends & allies / Rivals & enemies / Groups / Places / Other, with attitude meters.
 */
export function RelationsPanel({
  page,
  isDm,
  players,
  names,
}: {
  page: PageView
  /**
   * The viewer is a DM and not viewing as a player. Only then are the DM tools shown: data with a
   * `dm` block under a player's key must not bring them along.
   */
  isDm: boolean
  /** DM only (edit dialogs). */
  players: User[]
  names: Map<string, string>
}) {
  const { t } = useTranslation()
  const text = useKindText()
  const dm = isDm && Boolean(page.dm)
  const [adding, setAdding] = useState(false)
  const addButton = useRef<HTMLButtonElement>(null)
  // Where focus goes once a deleted relation's row is gone.
  const heading = useRef<HTMLHeadingElement>(null)
  const relations = page.relations ?? []
  // ADR-024: relations over their kind's limit since a restore, for the DM to resolve.
  const conflicts = new Set(dm ? (page.dm?.relationConflicts ?? []) : [])
  if (relations.length === 0 && !dm) return null
  return (
    <section aria-labelledby="page-relations" className="mt-12 border-t border-line pt-4">
      <div className="flex items-center justify-between gap-2">
        <h2 ref={heading} id="page-relations" tabIndex={-1} className="text-sm font-medium text-muted">
          {t('relation.title')}
        </h2>
        {dm ? (
          <Button ref={addButton} variant="secondary" size="sm" onClick={() => setAdding(true)}>
            <Plus aria-hidden />
            {t('relation.add')}
          </Button>
        ) : null}
      </div>
      {relations.length === 0 ? <p className="mt-2 text-sm text-muted">{t('relation.none')}</p> : null}
      {PANEL_GROUPS.map((group) => {
        const inGroup = relations.filter((relation) => relationMeta(relation.kind).group === group)
        if (inGroup.length === 0) return null
        return (
          <div key={group} className="mt-4">
            <h3 className="text-xs font-medium text-muted">{text.panelGroup(group)}</h3>
            <ul className="mt-1 flex flex-col divide-y divide-line">
              {inGroup.map((relation) => (
                <RelationItem
                  key={relation.id}
                  page={page}
                  isDm={dm}
                  relation={relation}
                  players={players}
                  names={names}
                  conflict={conflicts.has(relation.id)}
                  afterDelete={heading}
                />
              ))}
            </ul>
          </div>
        )
      })}
      {adding ? (
        <RelationDialog
          page={page}
          players={players}
          names={names}
          onClose={() => setAdding(false)}
          returnFocusTo={addButton}
        />
      ) : null}
    </section>
  )
}

function RelationItem({
  page,
  isDm,
  relation,
  players,
  names,
  conflict,
  afterDelete,
}: {
  page: PageView
  /** The panel shows DM tools (see `RelationsPanel`). */
  isDm: boolean
  relation: RelationView
  players: User[]
  names: Map<string, string>
  conflict: boolean
  /** Takes focus once the relation is deleted (its row, delete button included, goes away). */
  afterDelete: RefObject<HTMLElement | null>
}) {
  const { t } = useTranslation()
  const text = useKindText()
  const label = useRelationLabel()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const [editing, setEditing] = useState(false)
  const [deleting, setDeleting] = useState(false)
  const editButton = useRef<HTMLButtonElement>(null)
  const deleteButton = useRef<HTMLButtonElement>(null)
  // Where the delete dialog returns focus: its button, or `afterDelete` once deleted.
  const focusAfterDelete = useRef<HTMLElement | null>(null)
  const dm = isDm ? relation.dm : undefined
  const reveal = useMutation({
    mutationFn: (audience: Audience) => updateRelation(relation.id, { version: dm?.version ?? 0, audience }),
    onSettled: () => contentChanged(queryClient),
  })
  const remove = useMutation({
    mutationFn: () => deleteRelation(relation.id),
    onSuccess: () => {
      contentChanged(queryClient)
      focusAfterDelete.current = afterDelete.current
      setDeleting(false)
    },
  })
  const notes = Object.entries(
    (relation.notes ?? {}) as Record<string, { value?: string; audience?: unknown }>,
  ).filter(([, slot]) => slot.value)
  return (
    <li className="flex flex-col gap-1 py-2 text-sm">
      {conflict ? (
        <p role="note" className="text-xs text-wax">
          {t('relation.conflict')}
        </p>
      ) : null}
      <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
        <span>
          <span className="text-muted">{label(relation)}</span>{' '}
          <Link {...pageHref(relation.other)} className="font-medium underline-offset-2 hover:underline">
            {relation.other.title}
          </Link>
          {relation.descriptor ? <span className="text-muted"> · {relation.descriptor}</span> : null}
        </span>
        <span className="flex flex-wrap items-center gap-3">
          {relation.attitude?.towardOther !== undefined && relation.attitude.towardOther !== null ? (
            <AttitudeMeter value={relation.attitude.towardOther} label={t('relation.towardShort')} />
          ) : null}
          {relation.attitude?.fromOther !== undefined && relation.attitude.fromOther !== null ? (
            <AttitudeMeter value={relation.attitude.fromOther} label={t('relation.fromShort')} />
          ) : null}
        </span>
      </div>
      {relation.since || relation.until ? (
        <span className="text-xs text-muted">
          {[
            relation.since
              ? t('relation.sinceDate', { date: (relation.since as InWorldDate).display })
              : null,
            relation.until
              ? t('relation.untilDate', { date: (relation.until as InWorldDate).display })
              : null,
          ]
            .filter(Boolean)
            .join(' · ')}
        </span>
      ) : null}
      {notes.length ? (
        <dl className="grid grid-cols-[minmax(0,1fr)_minmax(0,2fr)] gap-x-3 gap-y-1 text-xs">
          {notes.map(([key, slot]) => (
            <div key={key} className="contents">
              <dt className="text-muted">{text.note(key)}</dt>
              <dd className="whitespace-pre-line">{slot.value}</dd>
            </div>
          ))}
        </dl>
      ) : null}
      {dm ? (
        <div className="flex flex-wrap items-center gap-2">
          <SealLabel audience={dm.audience} effective={dm.effectiveAudience} names={names} />
          <RevealActions
            audience={dm.audience}
            effective={dm.effectiveAudience}
            players={players}
            pending={reveal.isPending}
            legend={t('relation.audience')}
            size="xs"
            onReveal={(audience) => reveal.mutate(audience)}
          />
          <Button
            ref={editButton}
            variant="ghost"
            size="sm"
            className="h-7 text-xs"
            onClick={() => setEditing(true)}
          >
            <Pencil aria-hidden />
            {t('relation.edit')}
          </Button>
          <Button
            ref={deleteButton}
            variant="ghost"
            size="sm"
            className="h-7 text-xs"
            onClick={() => {
              focusAfterDelete.current = deleteButton.current
              remove.reset()
              setDeleting(true)
            }}
          >
            <Trash2 aria-hidden />
            {t('relation.delete')}
          </Button>
          {reveal.error ? <Alert tone="error">{toMessage(reveal.error).message}</Alert> : null}
        </div>
      ) : null}
      {editing ? (
        <RelationDialog
          page={page}
          relation={relation}
          players={players}
          names={names}
          onClose={() => setEditing(false)}
          returnFocusTo={editButton}
        />
      ) : null}
      <ConfirmDialog
        open={deleting}
        onOpenChange={setDeleting}
        title={t('relation.deleteTitle', { label: label(relation), page: relation.other.title })}
        description={t('relation.deleteBody')}
        confirmLabel={t('relation.delete')}
        pending={remove.isPending}
        error={remove.error ? toMessage(remove.error).message : undefined}
        returnFocusTo={focusAfterDelete}
        onConfirm={() => remove.mutate()}
      />
    </li>
  )
}

export type { RelationPreset }
