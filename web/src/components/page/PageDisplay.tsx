import type { JSONContent } from '@tiptap/core'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useRouter } from '@tanstack/react-router'
import { Eye, History, Lightbulb, Lock, Pencil, Trash2, UsersRound } from 'lucide-react'
import { type ReactNode, type RefObject, useCallback, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import {
  type Audience,
  contentChanged,
  contentKeys,
  type PageView,
  pageHref,
  type TreeNode,
  treeQuery,
  updatePage,
} from '@/api/content'
import { type UpdateRelationRequest, updateRelation } from '@/api/relations'
import { suggestionsModuleQuery } from '@/api/suggestions'
import { usePlayers } from '@/api/users'
import type { ViewerScope } from '@/api/viewer'
import { AssetImage } from '@/components/assets/AssetImage'
import { SealLabel } from '@/components/audience'
import { NewPageButton } from '@/components/NewPageButton'
import { RevealActions } from '@/components/RevealActions'
import { RichText, type RichTextContext } from '@/components/RichText'
import type { CapturedSelection, SuggestionMode } from '@/components/suggestions/selection'
import { SelectionMenu } from '@/components/suggestions/SelectionMenu'
import { SuggestionDialog } from '@/components/suggestions/SuggestionDialog'
import { SessionTranscript } from '@/components/transcripts/SessionTranscript'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { DerivedLists } from '@/kinds/DerivedLists'
import { conditionFor, kindMeta } from '@/kinds/meta'
import { NotMarkedHint, PlaceOnMap } from '@/kinds/PlaceOnMap'
import { kindModule } from '@/kinds/registry'
import { RelationsPanel } from '@/kinds/relations/RelationsPanel'
import { type SheetData, sheetData, sheetRequest, slotOf, withSectionAudience, withSlot } from '@/kinds/sheet'
import { type DmTools as SheetDmTools, SheetView } from '@/kinds/SheetView'
import { useKindText } from '@/kinds/text'
import { ALL_PLAYERS } from '@/lib/audience'
import { useErrorMessage } from '@/lib/errors'

import { withSecretAudience } from './reveal'
import { RevisionsDialog } from './RevisionsDialog'

/** One note of a relation as DMs get it: its text and the audience set on it. */
type GatedNote = { value?: string; audience?: Audience }

/** A page as the viewer sees it; DMs also get the seal, "Still hidden" and page tools. */
export function PageDisplay({ page, scope }: { page: PageView; scope: ViewerScope }) {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const dm = scope.isDm ? page.dm : undefined
  const { players, names } = usePlayers(Boolean(dm))

  // DM suggestions (ADR-156): only in the DM's own view, while the module is on and has a model.
  const suggestionsModule = useQuery({ ...suggestionsModuleQuery, enabled: Boolean(dm) })
  const suggestionsOn = Boolean(
    dm && suggestionsModule.data?.enabled && suggestionsModule.data.modelAvailable,
  )
  const article = useRef<HTMLElement>(null)
  const bodyText = useRef<HTMLDivElement>(null)
  const suggestButton = useRef<HTMLButtonElement>(null)
  const lastSelection = useRef<CapturedSelection | null>(null)
  const [lastPlayer, setLastPlayer] = useState<string | undefined>(undefined)
  const [suggesting, setSuggesting] = useState<{ mode: SuggestionMode; selection: CapturedSelection } | null>(
    null,
  )
  const [revealedTo, setRevealedTo] = useState<string | null>(null)
  const capture = useCallback((selection: CapturedSelection) => {
    lastSelection.current = selection
  }, [])
  const suggest = useCallback((mode: SuggestionMode, selection: CapturedSelection) => {
    setRevealedTo(null)
    setSuggesting({ mode, selection })
  }, [])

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
    // The reply is the page as the DM sees it: it goes under the key of the viewer the save was
    // made as, taken when it is sent, never under a player's the DM switched to meanwhile (ADR-068).
    onMutate: () => ({ key: contentKeys.page(scope, page.id) }),
    // The saved view carries the new version, so a quick second reveal doesn't conflict.
    onSuccess: (view, _change, { key }) => queryClient.setQueryData(key, view),
    onSettled: () => contentChanged(queryClient),
  })

  const revealBlock = (blockId: string, audience: Audience) => {
    if (page.body) save.mutate({ body: withSecretAudience(page.body, blockId, audience) })
  }
  // A block inside a sheet field lives in that field's document (ids are unique per document).
  const revealSheetBlock = (group: string, field: string, blockId: string, audience: Audience) => {
    const sheet = sheetData(page.sheet)
    const slot = slotOf(sheet, group, field)
    if (!slot?.value) return
    const value = withSecretAudience(slot.value, blockId, audience)
    save.mutate({ sheet: withSlot(sheet, group, field, { ...slot, value }) })
  }

  const baseContext: RichTextContext = {
    mentions: page.mentions ?? [],
    ...(dm
      ? { mentionStatus: new Map(dm.mentions.map((mention) => [mention.pageId, mention.status])), names }
      : {}),
  }
  /** The context of one document: the body (no slot) or a sheet field, with its own blocks. */
  const documentContext = (
    slot: { group: string; field: string } | undefined,
    reveal: (blockId: string, audience: Audience) => void,
  ): RichTextContext => {
    if (!dm) return baseContext
    const blocks = dm.secretBlocks.filter((block) =>
      slot ? block.slot?.group === slot.group && block.slot.field === slot.field : !block.slot,
    )
    const effective = new Map(blocks.map((block) => [block.id, block.effectiveAudience]))
    return {
      ...baseContext,
      secretEffective: effective,
      secretActions: ({ id, audience }) => (
        <RevealActions
          audience={audience}
          effective={effective.get(id)}
          players={players}
          pending={save.isPending}
          onReveal={(next) => reveal(id, next)}
        />
      ),
    }
  }
  const context = documentContext(undefined, revealBlock)

  // Relation-backed fields and "Still hidden" reveals need the relation's version.
  const revealRelation = useMutation({
    mutationFn: ({ id, change }: { id: string; change: Omit<UpdateRelationRequest, 'version'> }) => {
      const version = page.relations?.find((relation) => relation.id === id)?.dm?.version ?? 0
      return updateRelation(id, { version, ...change })
    },
    onSettled: () => contentChanged(queryClient),
  })
  /**
   * Reveals one note of a relation. Notes are saved all six at once, so the others go back as
   * stored. Shared secrets are DM-only by default, so they get an explicit audience (ADR-076);
   * the other notes go back to inheriting the relation's.
   */
  const revealRelationNote = (id: string, note: string) => {
    const relation = page.relations?.find((candidate) => candidate.id === id)
    if (!relation?.dm) return
    const notes: Record<string, GatedNote | undefined> = { ...(relation.notes ?? {}) }
    const slot: GatedNote = { ...(notes[note] ?? {}) }
    delete slot.audience
    if (note === 'sharedSecrets') slot.audience = ALL_PLAYERS
    notes[note] = slot
    revealRelation.mutate({ id, change: { notes } })
  }
  const sheetDm: SheetDmTools | undefined = dm
    ? {
        pageEffective: dm.effectiveAudience,
        names,
        players,
        pending: save.isPending || revealRelation.isPending,
        onSave: (sheet) => save.mutate({ sheet }),
        slotContext: (group, field) =>
          documentContext({ group, field }, (blockId, audience) =>
            revealSheetBlock(group, field, blockId, audience),
          ),
        onRevealRelation: (id, audience) => revealRelation.mutate({ id, change: { audience } }),
      }
    : undefined

  return (
    <div className="flex flex-col gap-10 xl:flex-row xl:items-start">
      <article ref={article} className="min-w-0 flex-1">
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
          <PlaceOnMap page={page} />
        </header>

        {dm ? (
          <DmTools
            page={page}
            dm={dm}
            names={names}
            onPublish={() => save.mutate({ audience: ALL_PLAYERS })}
            extra={
              <>
                {page.kind === 'sessionLog' ? <SessionTranscript pageId={page.id} /> : null}
                {suggestionsOn ? (
                  <SuggestButton
                    buttonRef={suggestButton}
                    onClick={() =>
                      suggest('checks', lastSelection.current ?? { text: '', blockIndex: undefined })
                    }
                  />
                ) : null}
              </>
            }
          />
        ) : null}
        {revealedTo !== null ? (
          <Alert tone="success" className="mt-4">
            {t('dialog.revealed', { ns: 'suggestions', name: revealedTo })}
          </Alert>
        ) : null}
        {save.error ? (
          <Alert tone="error" className="mt-4">
            {toMessage(save.error).message}
          </Alert>
        ) : null}
        {revealRelation.error ? (
          <Alert tone="error" className="mt-4">
            {toMessage(revealRelation.error).message}
          </Alert>
        ) : null}

        {page.sheet ? (
          <SheetView page={page} context={context} dm={sheetDm} part="infobox" />
        ) : page.image ? (
          // A sheet's infobox carries the image; an article shows it where the infobox would be.
          <AssetImage
            assetId={page.image.assetId}
            alt={page.image.alt ?? page.title}
            loading="eager"
            className="mt-6 block max-h-[28rem] w-auto max-w-full rounded-sm xl:float-right xl:mb-4 xl:ml-8 xl:max-w-80"
          />
        ) : null}
        {page.body ? (
          <div ref={bodyText}>
            <RichText doc={page.body} context={context} className="mt-8" />
          </div>
        ) : page.sheet ? null : (
          <p className="mt-8 text-muted">{dm ? t('page.emptyDm') : t('page.empty')}</p>
        )}
        {page.sheet ? <SheetView page={page} context={context} dm={sheetDm} part="sections" /> : null}
        <div className="clear-both" />
        {/* SPEC §6: derived lists in order: children, relations (and what derives from them), sessions, backlinks. */}
        <ChildPages page={page} scope={scope} />
        {dm && kindMeta(page.kind).allowedChildren.length ? (
          <div className="mt-6">
            <NewPageButton universeId={page.universe.id} parent={{ id: page.id, kind: page.kind }} />
          </div>
        ) : null}
        <RelationsPanel page={page} isDm={scope.isDm} players={players} names={names} />
        <DerivedLists page={page} />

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
          onRevealBlock={(id, slot) =>
            slot?.field
              ? revealSheetBlock(slot.group, slot.field, id, ALL_PLAYERS)
              : revealBlock(id, ALL_PLAYERS)
          }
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
          onRevealRelation={(id) => revealRelation.mutate({ id, change: { audience: ALL_PLAYERS } })}
          onRevealRelationNote={revealRelationNote}
        />
      ) : null}
      {suggestionsOn ? (
        <SelectionMenu
          region={article}
          body={bodyText}
          hidden={suggesting !== null}
          onCapture={capture}
          onPick={suggest}
        />
      ) : null}
      {suggestionsOn && suggesting ? (
        <SuggestionDialog
          page={page}
          scope={scope}
          start={suggesting.selection}
          mode={suggesting.mode}
          players={players}
          playerId={lastPlayer}
          onPlayer={setLastPlayer}
          returnFocusTo={suggestButton}
          onClose={() => setSuggesting(null)}
          onRevealed={(name) => {
            setSuggesting(null)
            setRevealedTo(name)
          }}
        />
      ) : null}
    </div>
  )
}

/** Opens DM suggestions with the text highlighted last, or none (to type or paste it). */
function SuggestButton({
  buttonRef,
  onClick,
}: {
  buttonRef: RefObject<HTMLButtonElement | null>
  onClick: () => void
}) {
  const { t } = useTranslation('suggestions')
  return (
    <Button
      ref={buttonRef}
      variant="secondary"
      size="sm"
      // Keep the highlighted text selected while the button is pressed.
      onMouseDown={(event) => event.preventDefault()}
      onClick={onClick}
    >
      <Lightbulb aria-hidden />
      {t('menu.open')}
    </Button>
  )
}

function DmTools({
  page,
  dm,
  names,
  onPublish,
  extra,
}: {
  page: PageView
  dm: NonNullable<PageView['dm']>
  names: Map<string, string>
  onPublish: () => void
  /** More page tools for DMs (a session's transcript, DM suggestions). */
  extra?: ReactNode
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
        {extra}
      </div>
      <NotMarkedHint page={page} />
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

/** The DM's "Still hidden" list (SPEC §4): everything on the page not all players can see. */
function StillHidden({
  page,
  names,
  pending,
  onRevealPage,
  onRevealBlock,
  onRevealSlot,
  onRevealRelation,
  onRevealRelationNote,
}: {
  page: PageView
  names: Map<string, string>
  pending: boolean
  onRevealPage: () => void
  onRevealBlock: (id: string, slot: { group: string; field?: string | null } | undefined) => void
  onRevealSlot: (group: string, field: string | undefined) => void
  onRevealRelation: (id: string) => void
  onRevealRelationNote: (id: string, note: string) => void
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
    if (item.kind === 'secretBlock') return onRevealBlock(item.id, item.slot ?? undefined)
    if (item.kind === 'section' || item.kind === 'field')
      return onRevealSlot(item.slot?.group ?? '', item.slot?.field ?? undefined)
    if (item.kind === 'relation') return onRevealRelation(item.id)
    if (item.kind === 'relationNote' && item.slot?.field)
      return onRevealRelationNote(item.id, item.slot.field)
  }
  /**
   * Why an item set for all players is still hidden. Only a container can reveal it further: for a
   * sheet section or field that is the field its condition depends on (ADR-077), for anything else
   * the page or universe around it.
   */
  const narrowedBy = (item: (typeof items)[number]) => {
    const condition =
      (item.kind === 'section' || item.kind === 'field') && item.slot
        ? conditionFor(page.kind, item.slot.group, item.slot.field ?? undefined)
        : undefined
    return condition
      ? t('sheet.conditionNarrowed', { field: text.fieldLabel(page.kind, condition.when[1]) })
      : t('stillHidden.narrowed')
  }
  // ADR-024: a restore can leave a relation over its kind's limit; the DM resolves it.
  const conflicts = page.dm?.relationConflicts ?? []
  return (
    <aside aria-labelledby="still-hidden" className="w-full shrink-0 xl:sticky xl:top-20 xl:w-72">
      <h2 id="still-hidden" className="flex items-center gap-2 text-sm font-medium text-muted">
        <Lock className="size-4 text-wax" aria-hidden />
        {t('stillHidden.title')}
      </h2>
      {conflicts.length ? (
        <div role="note" className="mt-2 rounded-sm border border-wax/40 p-2 text-sm">
          <p className="font-medium">{t('relation.conflictTitle', { count: conflicts.length })}</p>
          <p className="text-muted">{t('relation.conflictBody')}</p>
          <a href="#page-relations" className="underline underline-offset-2">
            {t('relation.conflictLink')}
          </a>
        </div>
      ) : null}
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
                <p className="text-muted">{narrowedBy(item)}</p>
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

/**
 * The pages under this one (SPEC §6 derived lists). Regions and sites show their whole subtree as
 * the viewer sees it ("sub-regions and sites"), each page under its nearest visible ancestor; other
 * kinds list their children.
 */
function ChildPages({ page, scope }: { page: PageView; scope: ViewerScope }) {
  const { t } = useTranslation()
  const nested = page.kind === 'region' || page.kind === 'site'
  const tree = useQuery({
    ...treeQuery(scope, page.universe.id),
    enabled: nested && Boolean(page.children?.length),
  })
  if (!page.children?.length) return null
  const below = new Map<string, TreeNode[]>()
  for (const node of tree.data ?? []) {
    if (!node.parentId) continue
    below.set(node.parentId, [...(below.get(node.parentId) ?? []), node])
  }
  const heading =
    page.kind === 'region'
      ? t('page.subRegions')
      : page.kind === 'site'
        ? t('page.subSites')
        : t('page.children')
  const list = (pages: readonly { id: string; title: string; slug: string }[], depth: number) => (
    <ul
      className={
        depth === 0 ? 'mt-2 flex flex-col gap-1' : 'mt-1 ml-4 flex flex-col gap-1 border-l border-line pl-3'
      }
    >
      {pages.map((child) => (
        <li key={child.id}>
          <Link {...pageHref(child)} className="font-serif text-read hover:underline">
            {child.title}
          </Link>
          {nested && below.get(child.id)?.length ? list(below.get(child.id) ?? [], depth + 1) : null}
        </li>
      ))}
    </ul>
  )
  return (
    <section aria-labelledby="page-children" className="mt-12 border-t border-line pt-4">
      <h2 id="page-children" className="text-sm font-medium text-muted">
        {heading}
      </h2>
      {list(page.children, 0)}
    </section>
  )
}
