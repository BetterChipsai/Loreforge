import type { JSONContent } from '@tiptap/core'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useBlocker, useRouter } from '@tanstack/react-router'
import { Check, CircleAlert, LoaderCircle, X } from 'lucide-react'
import {
  type KeyboardEvent,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react'
import { useTranslation } from 'react-i18next'

import { ApiRequestError, fetchClient, unwrap } from '@/api/client'
import {
  type Audience,
  contentChanged,
  contentKeys,
  type PageView,
  pageQuery,
  tagsQuery,
  treeQuery,
  updatePage,
  type UpdatePageRequest,
} from '@/api/content'
import { usePlayers } from '@/api/users'
import type { ViewerScope } from '@/api/viewer'
import { type PageImageDraft, PageImageField } from '@/components/assets/PageImageField'
import { AudienceControl } from '@/components/audience'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog, Dialog, DialogClose, DialogContent } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { RichTextEditor } from '@/editor/RichTextEditor'
import { UploadingContext } from '@/editor/uploading'
import { kindMeta, type PageKind } from '@/kinds/meta'
import { SheetEditor } from '@/kinds/SheetEditor'
import { type SheetData, sheetData, sheetRequest } from '@/kinds/sheet'
import { ALL_PLAYERS, intersectAudience, sameAudience } from '@/lib/audience'
import { useErrorMessage } from '@/lib/errors'

/** How long typing must pause before an autosave (SPEC §6: debounced autosave). */
const AUTOSAVE_MS = 1200

interface Draft {
  /** Fixed for the page's life (ADR-083); tags the sheet on save. */
  kind: PageKind
  title: string
  summary: string
  /** The portrait or cover (ADR-105). */
  image: PageImageDraft | null
  tags: string[]
  audience: Audience
  parentId: string | null
  body: JSONContent
  /** The kind's sheet (absent for generic articles). */
  sheet: SheetData | undefined
}

function draftOf(page: PageView): Draft {
  return {
    kind: page.kind,
    title: page.title,
    summary: page.summary ?? '',
    image: page.image ? { assetId: page.image.assetId, alt: page.image.alt ?? '' } : null,
    tags: (page.tags ?? []).map((tag) => tag.name),
    audience: page.dm?.audience ?? { kind: 'dm' },
    parentId: page.dm?.parentId ?? null,
    body: page.body ?? { type: 'doc', content: [{ type: 'paragraph' }] },
    sheet: page.sheet ? sheetData(page.sheet) : undefined,
  }
}

/** Only what changed since the last save goes to the server. */
function changes(saved: Draft, current: Draft): Omit<UpdatePageRequest, 'version'> {
  const patch: Omit<UpdatePageRequest, 'version'> = {}
  if (current.title !== saved.title) patch.title = current.title
  if (current.summary !== saved.summary) patch.summary = current.summary.trim() ? current.summary : null
  if (current.image?.assetId !== saved.image?.assetId || current.image?.alt !== saved.image?.alt) {
    // `null` removes the image; a blank description reads the title instead.
    const image = current.image
    patch.image = image ? { assetId: image.assetId, alt: image.alt.trim() ? image.alt : null } : null
  }
  if (current.tags.join('\u0000') !== saved.tags.join('\u0000')) patch.tags = current.tags
  if (!sameAudience(current.audience, saved.audience)) patch.audience = current.audience
  if (current.parentId !== saved.parentId) patch.parentId = current.parentId
  if (JSON.stringify(current.body) !== JSON.stringify(saved.body)) patch.body = current.body
  // The whole sheet goes back; the server's normalization is stateless (ADR-075).
  if (current.sheet && JSON.stringify(current.sheet) !== JSON.stringify(saved.sheet))
    patch.sheet = sheetRequest(saved.kind, current.sheet)
  return patch
}

type SaveState = 'saved' | 'pending' | 'saving' | 'error' | 'conflict'

/**
 * The page editor (SPEC §5.1, §6): fields plus the rich-text body, saved automatically with the
 * page `version` (409 on conflict, with reload or overwrite). Leaving saves first, and asks before
 * dropping changes that couldn't be saved.
 */
export function PageEditor({
  initial,
  scope,
  onReload,
}: {
  initial: PageView
  scope: ViewerScope
  onReload: () => void
}) {
  const { t } = useTranslation()
  const router = useRouter()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const ids = { title: useId(), body: useId(), summary: useId() }
  const { players, names } = usePlayers(true)

  const [draft, setDraft] = useState<Draft>(() => draftOf(initial))
  const [server, setServer] = useState<PageView>(initial)
  const [state, setState] = useState<SaveState>('saved')
  const [failure, setFailure] = useState<unknown>(null)
  const [conflictOpen, setConflictOpen] = useState(false)
  const [overwriteFailure, setOverwriteFailure] = useState<unknown>(null)

  // The newest draft, set with each change rather than after the render, so a save right after an
  // image goes in (leaving once its upload is done) includes it.
  const latest = useRef(draft)
  const saved = useRef<Draft>(draftOf(initial))
  const version = useRef(initial.dm?.version ?? 0)
  const timer = useRef<number | undefined>(undefined)
  const inFlight = useRef<Promise<boolean> | null>(null)
  const discarded = useRef(false)
  // Images the editors are still uploading, and the saves waiting for them to be in the text.
  const uploads = useRef(0)
  const uploadsDone = useRef<(() => void)[]>([])
  const countUploads = useCallback((change: number) => {
    uploads.current += change
    if (uploads.current === 0) for (const resolve of uploadsDone.current.splice(0)) resolve()
  }, [])

  const dirty = () => Object.keys(changes(saved.current, latest.current)).length > 0

  /** Saves what changed since the last save; resolves `false` if that failed. */
  const flush = async (): Promise<boolean> => {
    window.clearTimeout(timer.current)
    // One save at a time: edits made meanwhile go out in the next one.
    while (inFlight.current) await inFlight.current
    const current = latest.current
    const patch = changes(saved.current, current)
    if (Object.keys(patch).length === 0) {
      setState('saved')
      return true
    }
    setState('saving')
    const run = (async () => {
      try {
        const view = await updatePage(initial.id, { version: version.current, ...patch })
        version.current = view.dm?.version ?? version.current
        saved.current = current
        setServer(view)
        setFailure(null)
        queryClient.setQueryData(contentKeys.page(scope, initial.id), view)
        contentChanged(queryClient)
        setState(latest.current === current ? 'saved' : 'pending')
        return true
      } catch (error) {
        const conflict = error instanceof ApiRequestError && error.code === 'version_conflict'
        setFailure(error)
        setState(conflict ? 'conflict' : 'error')
        if (conflict) setConflictOpen(true)
        return false
      } finally {
        inFlight.current = null
      }
    })()
    inFlight.current = run
    return run
  }

  /** Saves until nothing is left to save, uploads included once they're in; `false` if a save failed. */
  const settle = async (): Promise<boolean> => {
    while (uploads.current > 0 || dirty() || inFlight.current) {
      if (uploads.current > 0) await new Promise<void>((resolve) => uploadsDone.current.push(resolve))
      else if (!(await flush())) return false
    }
    return true
  }

  const change = (patch: Partial<Draft>) => {
    latest.current = { ...latest.current, ...patch }
    setDraft(latest.current)
    setState('pending')
    window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => void flush(), AUTOSAVE_MS)
  }

  // Leaving the editor in the app waits for uploads and saves first; if that fails, the DM decides.
  // Closing the tab with unsaved changes or running uploads gets the browser's own warning.
  const settleRef = useRef(settle)
  const flushRef = useRef(flush)
  useLayoutEffect(() => {
    settleRef.current = settle
    flushRef.current = flush
  })
  const shouldBlockFn = useCallback(async () => !(await settleRef.current()), [])
  const enableBeforeUnload = useCallback(
    () =>
      uploads.current > 0 ||
      Object.keys(changes(saved.current, latest.current)).length > 0 ||
      inFlight.current !== null,
    [],
  )
  const blocker = useBlocker({ shouldBlockFn, enableBeforeUnload, withResolver: true })
  // A last save when the editor goes away without navigating (e.g. switching to view-as).
  useEffect(
    () => () => {
      if (!discarded.current) void flushRef.current()
    },
    [],
  )

  const overwrite = async () => {
    setOverwriteFailure(null)
    try {
      // Read the page again (not the cache), so the save carries their latest version.
      const fresh = await queryClient.fetchQuery({ ...pageQuery(scope, initial.id), staleTime: 0 })
      version.current = fresh.dm?.version ?? version.current
      saved.current = draftOf(fresh)
    } catch (error) {
      setOverwriteFailure(error)
      return
    }
    setConflictOpen(false)
    await flush()
  }

  const done = async () => {
    if (await settle()) {
      void router.navigate({ to: '/p/$pageId/{-$slug}', params: { pageId: initial.id, slug: server.slug } })
    }
  }

  const dm = server.dm
  const universeAudience = dm?.universeAudience
  const effective = useMemo(
    () => intersectAudience(draft.audience, universeAudience ?? ALL_PLAYERS),
    [draft.audience, universeAudience],
  )
  const env = useMemo(
    () => ({
      players,
      names,
      pageEffective: effective,
      mentionStatus: new Map((dm?.mentions ?? []).map((mention) => [mention.pageId, mention.status])),
    }),
    [players, names, dm, effective],
  )
  const failureMessage = failure ? toMessage(failure) : undefined
  // Relations change without touching the page's version, so the editor reads them live (ADR-078).
  const livePage = useQuery(pageQuery(scope, initial.id)).data
  const sheetError =
    failureMessage?.field?.startsWith('sheet') === true
      ? { field: failureMessage.field, message: failureMessage.message }
      : undefined

  const quickCreate = async (title: string) => {
    const page = await unwrap(
      fetchClient.POST('/api/v1/pages', { body: { universeId: initial.universe.id, title } }),
    )
    contentChanged(queryClient)
    return { id: page.id, title: page.title }
  }

  return (
    <div className="flex max-w-4xl flex-col gap-6">
      {/* The save bar has a fixed height, so the formatting toolbar can stick right below it. */}
      <div className="sticky top-14 z-20 -mx-4 flex h-12 items-center justify-between gap-3 border-b border-line bg-bg/95 px-4 backdrop-blur-sm md:-mx-10 md:px-10">
        <p className="min-w-0 truncate text-sm text-muted">
          {t('editor.editing')} · <span className="text-ink">{server.universe.name}</span>
        </p>
        <div className="flex shrink-0 items-center gap-3">
          <SaveIndicator state={state} message={failureMessage?.message} />
          <Button variant="primary" size="sm" onClick={() => void done()}>
            {t('editor.done')}
          </Button>
        </div>
      </div>

      {state === 'error' && failureMessage && (!failureMessage.field || failureMessage.field === 'sheet') ? (
        <Alert tone="error">{failureMessage.message}</Alert>
      ) : null}

      <Field
        label={t('page.title')}
        error={failureMessage?.field === 'title' ? failureMessage.message : undefined}
      >
        <Input
          id={ids.title}
          className="h-12 font-serif text-xl font-semibold"
          value={draft.title}
          maxLength={200}
          onChange={(event) => change({ title: event.target.value })}
        />
      </Field>

      <Field
        label={t('page.summary')}
        hint={t('page.summaryHint', { left: 300 - draft.summary.length })}
        error={failureMessage?.field === 'summary' ? failureMessage.message : undefined}
      >
        <textarea
          id={ids.summary}
          className="min-h-20 rounded-sm border border-control-border bg-surface px-3 py-2 font-serif text-read"
          value={draft.summary}
          maxLength={300}
          onChange={(event) => change({ summary: event.target.value })}
        />
      </Field>

      <PageImageField
        kind={initial.kind}
        title={draft.title}
        value={draft.image}
        error={failureMessage?.field === 'image' ? failureMessage.message : undefined}
        onChange={(image) => change({ image })}
      />

      <div className="grid gap-6 md:grid-cols-2">
        <AudienceControl
          legend={t('page.audience')}
          value={draft.audience}
          players={players}
          effective={effective}
          onChange={(audience) => change({ audience })}
        />
        <div className="flex flex-col gap-6">
          <ParentSelect
            scope={scope}
            universeId={initial.universe.id}
            pageId={initial.id}
            kind={initial.kind}
            value={draft.parentId}
            error={failureMessage?.field === 'parentId' ? failureMessage.message : undefined}
            onChange={(parentId) => change({ parentId })}
          />
          <TagInput
            value={draft.tags}
            error={failureMessage?.field === 'tags' ? failureMessage.message : undefined}
            onChange={(tags) => change({ tags })}
          />
        </div>
      </div>

      {draft.sheet ? (
        <UploadingContext.Provider value={countUploads}>
          <SheetEditor
            kind={initial.kind}
            sheet={draft.sheet}
            onChange={(sheet) => change({ sheet })}
            pageEffective={effective}
            players={players}
            names={names}
            env={env}
            onQuickCreate={quickCreate}
            livePage={livePage}
            error={sheetError}
          />
        </UploadingContext.Provider>
      ) : null}

      <div className="flex flex-col gap-2">
        <h2 id={ids.body} className="text-sm font-medium">
          {t('page.body')}
        </h2>
        <p className="text-sm text-muted">{t('editor.help')}</p>
        {failureMessage?.field === 'body' ? <Alert tone="error">{failureMessage.message}</Alert> : null}
        <UploadingContext.Provider value={countUploads}>
          <RichTextEditor
            content={draft.body}
            labelledBy={ids.body}
            env={env}
            onQuickCreate={quickCreate}
            onChange={(body) => change({ body })}
            toolbarClassName="top-[6.5rem]"
          />
        </UploadingContext.Provider>
      </div>

      {/* Closing the dialog means "keep editing": nothing is saved until the DM chooses. */}
      <Dialog open={conflictOpen} onOpenChange={setConflictOpen}>
        <DialogContent title={t('editor.conflict.title')} description={t('editor.conflict.body')}>
          {overwriteFailure ? (
            <Alert tone="error" className="mb-4">
              {toMessage(overwriteFailure).message}
            </Alert>
          ) : null}
          <div className="flex flex-wrap justify-end gap-2">
            <DialogClose asChild>
              <Button variant="secondary">{t('editor.conflict.keepEditing')}</Button>
            </DialogClose>
            <Button
              variant="secondary"
              onClick={() => {
                discarded.current = true
                onReload()
              }}
            >
              {t('editor.conflict.reload')}
            </Button>
            <Button variant="primary" onClick={() => void overwrite()}>
              {t('editor.conflict.overwrite')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
      <ConfirmDialog
        open={blocker.status === 'blocked'}
        onOpenChange={(open) => {
          if (!open) blocker.reset?.()
        }}
        title={t('editor.leave.title')}
        description={t('editor.leave.body')}
        confirmLabel={t('editor.leave.leave')}
        onConfirm={() => {
          discarded.current = true
          blocker.proceed?.()
        }}
      />
      <p className="text-sm text-muted">
        <Link
          to="/p/$pageId/{-$slug}"
          params={{ pageId: initial.id, slug: server.slug }}
          className="underline underline-offset-4"
        >
          {t('editor.viewPage')}
        </Link>
      </p>
    </div>
  )
}

function SaveIndicator({ state, message }: { state: SaveState; message: string | undefined }) {
  const { t } = useTranslation()
  const content = {
    saved: (
      <>
        <Check className="size-4 text-verdigris" aria-hidden />
        {t('editor.state.saved')}
      </>
    ),
    pending: <>{t('editor.state.pending')}</>,
    saving: (
      <>
        <LoaderCircle className="size-4 animate-spin" aria-hidden />
        {t('editor.state.saving')}
      </>
    ),
    error: (
      <>
        <CircleAlert className="size-4 text-wax" aria-hidden />
        {message ?? t('editor.state.error')}
      </>
    ),
    conflict: (
      <>
        <CircleAlert className="size-4 text-wax" aria-hidden />
        {t('editor.state.conflict')}
      </>
    ),
  }[state]
  return (
    <p role="status" className="flex items-center gap-1.5 text-sm text-muted">
      {content}
    </p>
  )
}

/**
 * The parent page ("Located in" for regions and sites, ADR-083): a page of the same universe of an
 * allowed kind, never this one or one below it. Kinds without parents show nothing.
 */
function ParentSelect({
  scope,
  universeId,
  pageId,
  kind,
  value,
  error,
  onChange,
}: {
  scope: ViewerScope
  universeId: string
  pageId: string
  kind: PageKind
  value: string | null
  error: string | undefined
  onChange: (parentId: string | null) => void
}) {
  const { t } = useTranslation()
  const allowed = kindMeta(kind).allowedParents
  const tree = useQuery({ ...treeQuery(scope, universeId), enabled: allowed.length > 0 })
  const options = useMemo(() => {
    const nodes = tree.data ?? []
    const children = new Map<string | undefined, typeof nodes>()
    for (const node of nodes) {
      const siblings = children.get(node.parentId ?? undefined) ?? []
      siblings.push(node)
      children.set(node.parentId ?? undefined, siblings)
    }
    const out: { id: string; label: string; disabled: boolean }[] = []
    const walk = (parent: string | undefined, depth: number) => {
      for (const node of children.get(parent) ?? []) {
        if (node.id === pageId) continue // not the page itself, nor anything below it
        // Pages of other kinds stay in the list (for indentation) but can't be chosen.
        out.push({
          id: node.id,
          label: `${' '.repeat(depth)}${node.title}`,
          disabled: !allowed.includes(node.kind),
        })
        walk(node.id, depth + 1)
      }
    }
    walk(undefined, 0)
    return out
  }, [tree.data, pageId, allowed])

  if (allowed.length === 0) return null
  const label = allowed.includes('generic') ? t('page.parent') : t('page.locatedIn')
  return (
    <Field label={label} error={error}>
      <select
        className="h-10 rounded-sm border border-control-border bg-surface px-2 text-sm"
        value={value ?? ''}
        onChange={(event) => onChange(event.target.value || null)}
      >
        <option value="">{t('page.noParent')}</option>
        {options.map((option) => (
          <option key={option.id} value={option.id} disabled={option.disabled}>
            {option.label}
          </option>
        ))}
      </select>
    </Field>
  )
}

/** Tags: DM organization unless a tag is marked player-visible (SPEC §5.1). */
function TagInput({
  value,
  error,
  onChange,
}: {
  value: string[]
  error: string | undefined
  onChange: (tags: string[]) => void
}) {
  const { t } = useTranslation()
  const listId = useId()
  const [text, setText] = useState('')
  const known = useQuery(tagsQuery)

  const add = () => {
    const name = text.trim().replace(/,$/, '').trim()
    if (name && !value.some((tag) => tag.toLowerCase() === name.toLowerCase())) onChange([...value, name])
    setText('')
  }
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Enter' || event.key === ',') {
      event.preventDefault()
      add()
    }
  }

  return (
    <div className="flex flex-col gap-2">
      <Field label={t('page.tags')} hint={t('page.tagsHint')} error={error}>
        <Input
          value={text}
          list={listId}
          maxLength={40}
          onChange={(event) => setText(event.target.value)}
          onKeyDown={onKeyDown}
          onBlur={add}
        />
      </Field>
      <datalist id={listId}>
        {(known.data ?? []).map((tag) => (
          <option key={tag.id} value={tag.name} />
        ))}
      </datalist>
      {value.length ? (
        <ul className="flex flex-wrap gap-1.5">
          {value.map((tag) => (
            <li
              key={tag}
              className="inline-flex items-center gap-1 rounded-sm border border-line py-0.5 pr-0.5 pl-1.5 text-xs"
            >
              {tag}
              <button
                type="button"
                className="rounded-sm p-0.5 hover:bg-ink/8"
                aria-label={t('page.removeTag', { tag })}
                onClick={() => onChange(value.filter((other) => other !== tag))}
              >
                <X className="size-3" aria-hidden />
              </button>
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  )
}
