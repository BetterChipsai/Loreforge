import type { JSONContent } from '@tiptap/core'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Link, useRouter } from '@tanstack/react-router'
import { Eye, History, Lock, Pencil, Trash2, UsersRound } from 'lucide-react'
import { Popover } from 'radix-ui'
import { useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import {
  type Audience,
  contentChanged,
  contentKeys,
  type PageView,
  pageHref,
  updatePage,
} from '@/api/content'
import { updateRelation } from '@/api/relations'
import { usePlayers } from '@/api/users'
import type { ViewerScope } from '@/api/viewer'
import { AudienceControl, SealLabel } from '@/components/audience'
import { NewPageButton } from '@/components/NewPageButton'
import { RichText } from '@/components/RichText'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { DerivedLists } from '@/kinds/DerivedLists'
import { kindMeta } from '@/kinds/meta'
import { kindModule } from '@/kinds/registry'
import { RelationsPanel } from '@/kinds/relations/RelationsPanel'
import { type SheetData, sheetData, sheetRequest, slotOf, withSectionAudience, withSlot } from '@/kinds/sheet'
import { type DmTools as SheetDmTools, SheetView } from '@/kinds/SheetView'
import { useKindText } from '@/kinds/text'
import { ALL_PLAYERS } from '@/lib/audience'
import { useErrorMessage } from '@/lib/errors'

import { withSecretAudience } from './reveal'
import { RevisionsDialog } from './RevisionsDialog'

/** A page as the viewer sees it; DMs also get the seal, "Still hidden" and page tools. */
export function PageDisplay({ page, scope }: { page: PageView; scope: ViewerScope }) {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const dm = scope.isDm ? page.dm : undefined
  const { players, names } = usePlayers(Boolean(dm))

  const save = useMutation({
    mutationFn: (change: { audience?: Audience; body?: JSONContent; sheet?: SheetData }) => {
      if (!dm) throw new Error('only DMs change pages')
      const { sheet, ...rest } = change
      return updatePage(page.id, {
        version: dm.version,
        ...rest,
        ...(sheet ? { sheet: sheetRequest(page.kind, sheet) } : {}),
      })
    },
    // The saved view carries the new version, so a quick second reveal doesn't conflict.
    onSuccess: (view) => queryClient.setQueryData(contentKeys.page(scope, page.id), view),
    onSettled: () => contentChanged(queryClient),
  })

  const revealBlock = (blockId: string, audience: Audience) => {
    if (page.body) save.mutate({ body: withSecretAudience(page.body, blockId, audience) })
  }

  const context = {
    mentions: page.mentions ?? [],
    ...(dm
      ? {
          mentionStatus: new Map(dm.mentions.map((mention) => [mention.pageId, mention.status])),
          // The body's blocks; blocks inside sheet fields are keyed by their field (slot).
          secretEffective: new Map(
            dm.secretBlocks
              .filter((block) => !block.slot)
              .map((block) => [block.id, block.effectiveAudience]),
          ),
          names,
          secretActions: ({ id, audience }: { id: string; audience: Audience }) => (
            <RevealActions
              audience={audience}
              effective={dm.secretBlocks.find((block) => block.id === id)?.effectiveAudience}
              players={players}
              pending={save.isPending}
              onReveal={(next) => revealBlock(id, next)}
            />
          ),
        }
      : {}),
  }

  const sheetDm: SheetDmTools | undefined = dm
    ? {
        pageEffective: dm.effectiveAudience,
        names,
        pending: save.isPending,
        onSave: (sheet) => save.mutate({ sheet }),
      }
    : undefined
  // Relation-backed fields and "Still hidden" reveals need the relation's version.
  const revealRelation = useMutation({
    mutationFn: (id: string) => {
      const version = page.relations?.find((relation) => relation.id === id)?.dm?.version ?? 0
      return updateRelation(id, { version, audience: ALL_PLAYERS })
    },
    onSettled: () => contentChanged(queryClient),
  })

  return (
    <div className="flex flex-col gap-10 xl:flex-row xl:items-start">
      <article className="min-w-0 flex-1">
        <nav aria-label={t('page.breadcrumbs')} className="mb-3 text-sm text-muted">
          <ol className="flex flex-wrap items-center gap-x-1.5">
            <li>
              <Link
                to="/u/$universeId"
                params={{ universeId: page.universe.id }}
                className="hover:text-ink hover:underline"
              >
                {page.universe.name}
              </Link>
            </li>
            {(page.ancestors ?? []).map((ancestor) => (
              <li key={ancestor.id} className="flex items-center gap-1.5">
                <span aria-hidden>›</span>
                <Link {...pageHref(ancestor)} className="hover:text-ink hover:underline">
                  {ancestor.title}
                </Link>
              </li>
            ))}
          </ol>
        </nav>
        <header>
          <h1 className="font-serif text-2xl font-semibold md:text-3xl">{page.title}</h1>
          <KindSubtitle page={page} />
          {page.summary ? (
            <p className="mt-2 max-w-[68ch] font-serif text-read text-muted">{page.summary}</p>
          ) : null}
          {page.tags?.length ? (
            <ul aria-label={t('page.tags')} className="mt-3 flex flex-wrap gap-1.5">
              {page.tags.map((tag) => (
                <li
                  key={tag.name}
                  className="rounded-sm border border-line px-1.5 py-0.5 text-xs text-muted"
                  title={tag.playerVisible === false ? t('page.tagDmOnly') : undefined}
                >
                  {tag.playerVisible === false ? (
                    <Lock className="mr-1 inline size-3 text-wax" aria-hidden />
                  ) : null}
                  {tag.name}
                </li>
              ))}
            </ul>
          ) : null}
        </header>

        {dm ? (
          <DmTools
            page={page}
            dm={dm}
            names={names}
            onPublish={() => save.mutate({ audience: ALL_PLAYERS })}
          />
        ) : null}
        {save.error ? (
          <Alert tone="error" className="mt-4">
            {toMessage(save.error).message}
          </Alert>
        ) : null}

        {page.sheet ? <SheetView page={page} context={context} dm={sheetDm} part="infobox" /> : null}
        {page.body ? (
          <RichText doc={page.body} context={context} className="mt-8" />
        ) : page.sheet ? null : (
          <p className="mt-8 text-muted">{dm ? t('page.emptyDm') : t('page.empty')}</p>
        )}
        {page.sheet ? <SheetView page={page} context={context} dm={sheetDm} part="sections" /> : null}
        <div className="clear-both" />
        <RelationsPanel page={page} players={players} names={names} />
        <DerivedLists page={page} />

        {page.children?.length ? (
          <section aria-labelledby="page-children" className="mt-12 border-t border-line pt-4">
            <h2 id="page-children" className="text-sm font-medium text-muted">
              {t('page.children')}
            </h2>
            <ul className="mt-2 flex flex-col gap-1">
              {page.children.map((child) => (
                <li key={child.id}>
                  <Link {...pageHref(child)} className="font-serif text-read hover:underline">
                    {child.title}
                  </Link>
                </li>
              ))}
            </ul>
          </section>
        ) : null}
        {dm && kindMeta(page.kind).allowedChildren.length ? (
          <div className="mt-6">
            <NewPageButton universeId={page.universe.id} parent={{ id: page.id, kind: page.kind }} />
          </div>
        ) : null}

        {page.backlinks?.length ? (
          <section aria-labelledby="page-backlinks" className="mt-10 border-t border-line pt-4">
            <h2 id="page-backlinks" className="text-sm font-medium text-muted">
              {t('page.backlinks')}
            </h2>
            <ul className="mt-2 flex flex-col gap-1">
              {page.backlinks.map((link) => (
                <li key={link.id}>
                  <Link {...pageHref(link)} className="font-serif text-read hover:underline">
                    {link.title}
                  </Link>
                </li>
              ))}
            </ul>
          </section>
        ) : null}
      </article>

      {dm ? (
        <StillHidden
          page={page}
          names={names}
          pending={save.isPending || revealRelation.isPending}
          onRevealPage={() => save.mutate({ audience: ALL_PLAYERS })}
          onRevealBlock={(id) => revealBlock(id, ALL_PLAYERS)}
          onRevealSlot={(group, field) => {
            const sheet = sheetData(page.sheet)
            if (!field) return save.mutate({ sheet: withSectionAudience(sheet, group, undefined) })
            const meta = kindMeta(page.kind)
              .groups.find((candidate) => candidate.key === group)
              ?.fields.find((candidate) => candidate.key === field)
            const slot = slotOf(sheet, group, field)
            // Inherit, unless the field is DM-only by default (ADR-076).
            const audience = meta?.defaultAudience === 'dm' ? ALL_PLAYERS : undefined
            save.mutate({ sheet: withSlot(sheet, group, field, { ...slot, audience }) })
          }}
          onRevealRelation={(id) => revealRelation.mutate(id)}
        />
      ) : null}
    </div>
  )
}

function DmTools({
  page,
  dm,
  names,
  onPublish,
}: {
  page: PageView
  dm: NonNullable<PageView['dm']>
  names: Map<string, string>
  onPublish: () => void
}) {
  const { t } = useTranslation()
  const router = useRouter()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const [trashing, setTrashing] = useState(false)
  const [revisions, setRevisions] = useState(false)
  const trashButton = useRef<HTMLButtonElement>(null)
  const revisionsButton = useRef<HTMLButtonElement>(null)

  const trash = useMutation({
    mutationFn: () => unwrap(fetchClient.DELETE('/api/v1/pages/{id}', { params: { path: { id: page.id } } })),
    onSuccess: () => {
      contentChanged(queryClient)
      setTrashing(false)
      void router.navigate({ to: '/u/$universeId', params: { universeId: page.universe.id } })
    },
  })

  return (
    <div className="mt-5 flex flex-col gap-3 border-y border-line py-3">
      <div className={page.dm?.effectiveAudience.kind === 'allPlayers' ? 'text-sm text-muted' : ''}>
        {dm.effectiveAudience.kind === 'allPlayers' ? (
          <span className="inline-flex items-center gap-2 text-sm text-muted">
            <UsersRound className="size-4" aria-hidden />
            {t('page.visibleToAll')}
          </span>
        ) : (
          <SealLabel audience={dm.audience} effective={dm.effectiveAudience} names={names} />
        )}
      </div>
      <div className="flex flex-wrap gap-2">
        <Button asChild variant="primary" size="sm">
          <Link to="/edit/$pageId" params={{ pageId: page.id }}>
            <Pencil aria-hidden />
            {t('page.edit')}
          </Link>
        </Button>
        {dm.audience.kind !== 'allPlayers' ? (
          <Button variant="secondary" size="sm" onClick={onPublish}>
            <Eye aria-hidden />
            {t('reveal.pageToAll')}
          </Button>
        ) : null}
        <Button ref={revisionsButton} variant="secondary" size="sm" onClick={() => setRevisions(true)}>
          <History aria-hidden />
          {t('revisions.open')}
        </Button>
        <Button
          ref={trashButton}
          variant="secondary"
          size="sm"
          onClick={() => {
            trash.reset()
            setTrashing(true)
          }}
        >
          <Trash2 aria-hidden />
          {t('page.trash')}
        </Button>
      </div>
      <ConfirmDialog
        open={trashing}
        onOpenChange={setTrashing}
        title={t('page.trashTitle', { title: page.title })}
        description={t('page.trashBody')}
        confirmLabel={t('page.trash')}
        pending={trash.isPending}
        error={trash.error ? toMessage(trash.error).message : undefined}
        returnFocusTo={trashButton}
        onConfirm={() => trash.mutate()}
      />
      {revisions ? (
        <RevisionsDialog page={page} onClose={() => setRevisions(false)} returnFocusTo={revisionsButton} />
      ) : null}
    </div>
  )
}

function RevealActions({
  audience,
  effective,
  players,
  pending,
  onReveal,
}: {
  audience: Audience
  effective: Audience | undefined
  players: ReturnType<typeof usePlayers>['players']
  pending: boolean
  onReveal: (audience: Audience) => void
}) {
  const { t } = useTranslation()
  const [draft, setDraft] = useState<Audience>(audience)
  return (
    <div className="flex flex-wrap gap-1">
      {audience.kind !== 'allPlayers' ? (
        <Button variant="ghost" size="sm" disabled={pending} onClick={() => onReveal(ALL_PLAYERS)}>
          <Eye aria-hidden />
          {t('reveal.toAll')}
        </Button>
      ) : null}
      <Popover.Root onOpenChange={(open) => open && setDraft(audience)}>
        <Popover.Trigger asChild>
          <Button variant="ghost" size="sm">
            {t('reveal.to')}
          </Button>
        </Popover.Trigger>
        <Popover.Portal>
          <Popover.Content
            align="end"
            sideOffset={6}
            className="z-50 flex w-80 flex-col gap-3 rounded-md border border-line bg-surface p-4 text-ink shadow-popover data-[state=open]:animate-fade-in"
          >
            <AudienceControl
              legend={t('editor.secret.whoSees')}
              value={draft}
              onChange={setDraft}
              players={players}
              effective={effective}
            />
            <Popover.Close asChild>
              <Button variant="primary" size="sm" disabled={pending} onClick={() => onReveal(draft)}>
                {t('reveal.apply')}
              </Button>
            </Popover.Close>
          </Popover.Content>
        </Popover.Portal>
      </Popover.Root>
    </div>
  )
}

/** The DM's "Still hidden" list (SPEC §4): everything on the page not all players can see. */
function StillHidden({
  page,
  names,
  pending,
  onRevealPage,
  onRevealBlock,
  onRevealSlot,
  onRevealRelation,
}: {
  page: PageView
  names: Map<string, string>
  pending: boolean
  onRevealPage: () => void
  onRevealBlock: (id: string) => void
  onRevealSlot: (group: string, field: string | undefined) => void
  onRevealRelation: (id: string) => void
}) {
  const { t } = useTranslation()
  const text = useKindText()
  const items = page.dm?.stillHidden ?? []
  const title = (item: (typeof items)[number]) => {
    switch (item.kind) {
      case 'page':
        return t('stillHidden.page')
      case 'secretBlock':
        return item.label ?? t('stillHidden.secretBlock')
      case 'section':
        return text.group(page.kind, item.slot?.group ?? '')
      case 'field':
        return text.fieldLabel(page.kind, item.slot?.field ?? '')
      case 'relation':
        return t('stillHidden.relation')
      case 'relationNote':
        return text.note(item.slot?.field ?? '')
    }
  }
  const reveal = (item: (typeof items)[number]) => {
    if (item.kind === 'page') return onRevealPage()
    if (item.kind === 'secretBlock' && !item.slot) return onRevealBlock(item.id)
    if (item.kind === 'section' || item.kind === 'field')
      return onRevealSlot(item.slot?.group ?? '', item.slot?.field ?? undefined)
    if (item.kind === 'relation') return onRevealRelation(item.id)
  }
  // Blocks inside sheet fields and relation notes are revealed where they are edited.
  const oneClick = (item: (typeof items)[number]) =>
    item.kind !== 'relationNote' && !(item.kind === 'secretBlock' && item.slot)
  return (
    <aside aria-labelledby="still-hidden" className="w-full shrink-0 xl:sticky xl:top-20 xl:w-72">
      <h2 id="still-hidden" className="flex items-center gap-2 text-sm font-medium text-muted">
        <Lock className="size-4 text-wax" aria-hidden />
        {t('stillHidden.title')}
      </h2>
      {items.length === 0 ? (
        <p className="mt-2 text-sm text-muted">{t('stillHidden.none')}</p>
      ) : (
        <ul className="mt-2 flex flex-col gap-2">
          {items.map((item) => (
            <li
              key={`${item.kind}:${item.id}:${item.slot?.group ?? ''}:${item.slot?.field ?? ''}`}
              className="seal text-sm"
            >
              <p className="font-medium">{title(item)}</p>
              {item.excerpt ? <p className="font-serif text-muted">{item.excerpt}</p> : null}
              <SealLabel audience={item.audience} effective={item.effectiveAudience} names={names} />
              {item.audience.kind === 'allPlayers' ? (
                // Only its container can reveal it further; a reveal here would change nothing.
                <p className="text-muted">{t('stillHidden.narrowed')}</p>
              ) : !oneClick(item) ? (
                <p className="text-muted">{t('stillHidden.revealInEditor')}</p>
              ) : (
                <Button variant="secondary" size="sm" disabled={pending} onClick={() => reveal(item)}>
                  <Eye aria-hidden />
                  {t('reveal.toAll')}
                </Button>
              )}
            </li>
          ))}
        </ul>
      )}
    </aside>
  )
}

/** The kind's line under the title (an epithet, a session's number and dates…), from the viewer's sheet. */
function KindSubtitle({ page }: { page: PageView }) {
  const Subtitle = kindModule(page.kind).Subtitle
  if (!Subtitle || !page.sheet) return null
  return (
    <div className="mt-1 text-sm text-muted">
      <Subtitle page={page} sheet={sheetData(page.sheet)} />
    </div>
  )
}
