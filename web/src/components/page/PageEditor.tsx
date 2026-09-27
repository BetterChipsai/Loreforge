import type { JSONContent } from '@tiptap/core'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useRouter } from '@tanstack/react-router'
import { Check, CircleAlert, LoaderCircle, X } from 'lucide-react'
import { type KeyboardEvent, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react'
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
import { AudienceControl } from '@/components/audience'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { RichTextEditor } from '@/editor/RichTextEditor'
import { intersectAudience, sameAudience } from '@/lib/audience'
import { useErrorMessage } from '@/lib/errors'

/** How long typing must pause before an autosave (SPEC §6: debounced autosave). */
const AUTOSAVE_MS = 1200

interface Draft {
  title: string
  summary: string
  tags: string[]
  audience: Audience
  parentId: string | null
  body: JSONContent
}

function draftOf(page: PageView): Draft {
  return {
    title: page.title,
    summary: page.summary ?? '',
    tags: (page.tags ?? []).map((tag) => tag.name),
    audience: page.dm?.audience ?? { kind: 'dm' },
    parentId: page.dm?.parentId ?? null,
    body: page.body ?? { type: 'doc', content: [{ type: 'paragraph' }] },
  }
}

/** Only what changed since the last save goes to the server. */
function changes(saved: Draft, current: Draft): Omit<UpdatePageRequest, 'version'> {
  const patch: Omit<UpdatePageRequest, 'version'> = {}
  if (current.title !== saved.title) patch.title = current.title
  if (current.summary !== saved.summary) patch.summary = current.summary.trim() ? current.summary : null
  if (current.tags.join('\u0000') !== saved.tags.join('\u0000')) patch.tags = current.tags
  if (!sameAudience(current.audience, saved.audience)) patch.audience = current.audience
  if (current.parentId !== saved.parentId) patch.parentId = current.parentId
  if (JSON.stringify(current.body) !== JSON.stringify(saved.body)) patch.body = current.body
  return patch
}

type SaveState = 'saved' | 'pending' | 'saving' | 'error' | 'conflict'

/**
 * The page editor (SPEC §5.1, §6): fields plus the rich-text body, saved automatically with the
 * page `version` (409 on conflict, with reload or overwrite).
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

  const latest = useRef(draft)
  const saved = useRef<Draft>(draftOf(initial))
  const version = useRef(initial.dm?.version ?? 0)
  const timer = useRef<number | undefined>(undefined)
  const inFlight = useRef<Promise<void> | null>(null)
  const again = useRef(false)
  useLayoutEffect(() => {
    latest.current = draft
  })

  const flush = async (): Promise<void> => {
    window.clearTimeout(timer.current)
    if (inFlight.current) {
      again.current = true
      return inFlight.current
    }
    const current = latest.current
    const patch = changes(saved.current, current)
    if (Object.keys(patch).length === 0) {
      setState('saved')
      return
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
      } catch (error) {
        setFailure(error)
        setState(error instanceof ApiRequestError && error.code === 'version_conflict' ? 'conflict' : 'error')
      } finally {
        inFlight.current = null
      }
    })()
    inFlight.current = run
    await run
    if (again.current) {
      again.current = false
      await flush()
    }
  }

  const change = (patch: Partial<Draft>) => {
    setDraft((current) => ({ ...current, ...patch }))
    setState('pending')
    window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => void flush(), AUTOSAVE_MS)
  }

  // Save what's left when leaving the editor, and warn before closing the tab with changes.
  const flushRef = useRef(flush)
  useLayoutEffect(() => {
    flushRef.current = flush
  })
  useEffect(() => {
    const warn = (event: BeforeUnloadEvent) => {
      if (Object.keys(changes(saved.current, latest.current)).length > 0) event.preventDefault()
    }
    window.addEventListener('beforeunload', warn)
    return () => {
      window.removeEventListener('beforeunload', warn)
      void flushRef.current()
    }
  }, [])

  const overwrite = async () => {
    const fresh = await queryClient.fetchQuery(pageQuery(scope, initial.id))
    version.current = fresh.dm?.version ?? version.current
    saved.current = draftOf(fresh)
    setState('pending')
    await flush()
  }

  const done = async () => {
    await flush()
    if (Object.keys(changes(saved.current, latest.current)).length === 0) {
      void router.navigate({ to: '/p/$pageId/{-$slug}', params: { pageId: initial.id, slug: server.slug } })
    }
  }

  const dm = server.dm
  const universeAudience = dm?.universeAudience ?? { kind: 'allPlayers' }
  const effective = intersectAudience(draft.audience, universeAudience)
  const env = useMemo(
    () => ({
      players,
      names,
      secretEffective: new Map((dm?.secretBlocks ?? []).map((block) => [block.id, block.effectiveAudience])),
      pageEffective: effective,
      mentionStatus: new Map((dm?.mentions ?? []).map((mention) => [mention.pageId, mention.status])),
    }),
    [players, names, dm, effective],
  )
  const failureMessage = failure ? toMessage(failure) : undefined

  const quickCreate = async (title: string) => {
    const page = await unwrap(
      fetchClient.POST('/api/v1/pages', { body: { universeId: initial.universe.id, title } }),
    )
    contentChanged(queryClient)
    return { id: page.id, title: page.title }
  }

  return (
    <div className="flex max-w-4xl flex-col gap-6">
      <div className="sticky top-14 z-20 -mx-4 flex flex-wrap items-center justify-between gap-3 border-b border-line bg-bg/95 px-4 py-2 backdrop-blur-sm md:-mx-10 md:px-10">
        <p className="text-sm text-muted">
          {t('editor.editing')} · <span className="text-ink">{server.universe.name}</span>
        </p>
        <div className="flex items-center gap-3">
          <SaveIndicator state={state} message={failureMessage?.message} />
          <Button variant="primary" size="sm" onClick={() => void done()}>
            {t('editor.done')}
          </Button>
        </div>
      </div>

      {state === 'error' && failureMessage && !failureMessage.field ? (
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

      <div className="flex flex-col gap-2">
        <h2 id={ids.body} className="text-sm font-medium">
          {t('page.body')}
        </h2>
        <p className="text-sm text-muted">{t('editor.help')}</p>
        {failureMessage?.field === 'body' ? <Alert tone="error">{failureMessage.message}</Alert> : null}
        <RichTextEditor
          content={draft.body}
          labelledBy={ids.body}
          env={env}
          onQuickCreate={quickCreate}
          onChange={(body) => change({ body })}
        />
      </div>

      <Dialog open={state === 'conflict'} onOpenChange={() => undefined}>
        <DialogContent title={t('editor.conflict.title')} description={t('editor.conflict.body')}>
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="secondary" onClick={onReload}>
              {t('editor.conflict.reload')}
            </Button>
            <Button variant="primary" onClick={() => void overwrite()}>
              {t('editor.conflict.overwrite')}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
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

/** The parent page: any page of the same universe except this one and those below it. */
function ParentSelect({
  scope,
  universeId,
  pageId,
  value,
  error,
  onChange,
}: {
  scope: ViewerScope
  universeId: string
  pageId: string
  value: string | null
  error: string | undefined
  onChange: (parentId: string | null) => void
}) {
  const { t } = useTranslation()
  const tree = useQuery(treeQuery(scope, universeId))
  const options = useMemo(() => {
    const nodes = tree.data ?? []
    const children = new Map<string | undefined, typeof nodes>()
    for (const node of nodes) {
      const siblings = children.get(node.parentId ?? undefined) ?? []
      siblings.push(node)
      children.set(node.parentId ?? undefined, siblings)
    }
    const out: { id: string; label: string }[] = []
    const walk = (parent: string | undefined, depth: number) => {
      for (const node of children.get(parent) ?? []) {
        if (node.id === pageId) continue // not the page itself, nor anything below it
        out.push({ id: node.id, label: `${' '.repeat(depth)}${node.title}` })
        walk(node.id, depth + 1)
      }
    }
    walk(undefined, 0)
    return out
  }, [tree.data, pageId])

  return (
    <Field label={t('page.parent')} error={error}>
      <select
        className="h-10 rounded-sm border border-control-border bg-surface px-2 text-sm"
        value={value ?? ''}
        onChange={(event) => onChange(event.target.value || null)}
      >
        <option value="">{t('page.noParent')}</option>
        {options.map((option) => (
          <option key={option.id} value={option.id}>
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
