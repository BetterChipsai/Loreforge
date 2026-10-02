import { QueryClientContext } from '@tanstack/react-query'
import type { JSONContent } from '@tiptap/core'
import { EditorContent, useEditor, useEditorState, type Editor } from '@tiptap/react'
import {
  Bold,
  Heading2,
  Heading3,
  Highlighter,
  ImagePlus,
  Italic,
  Link2,
  List,
  ListOrdered,
  Lock,
  Quote,
  Redo2,
  Strikethrough,
  Underline,
  Undo2,
} from 'lucide-react'
import { Popover } from 'radix-ui'
import {
  type FormEvent,
  type ReactNode,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react'
import { useTranslation } from 'react-i18next'

import { assetsChanged } from '@/api/assets'
import { fetchClient, unwrap } from '@/api/client'
import { meQueryOptions } from '@/api/session'
import { scopeFor } from '@/api/viewer'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/cn'
import { useErrorMessage } from '@/lib/errors'

import { type EditorEnvironment, EditorEnvironmentContext } from './context'
import { buildExtensions, type EditorProfile, SAFE_LINK } from './extensions'
import { chooseImages, type ImageNotice } from './image'
import { UploadingContext } from './uploading'

/**
 * The rich-text editor (SPEC §5.2): TipTap with page mentions (`@`, `[[`), secret blocks, images,
 * a slash menu and link sanitizing. It emits TipTap JSON; the server validates every save (INV-7).
 */
export function RichTextEditor({
  content,
  onChange,
  labelledBy,
  env,
  onQuickCreate,
  toolbarClassName = 'top-14',
  placeholder,
  profile = 'full',
}: {
  content: JSONContent | null | undefined
  onChange: (doc: JSONContent) => void
  labelledBy: string
  env: EditorEnvironment
  /** Creates a DM-only page for a mention and returns it. */
  onQuickCreate: (title: string) => Promise<{ id: string; title: string }>
  /** Where the toolbar sticks, below whatever else sticks above the editor. */
  toolbarClassName?: string
  /** Shown while the document is empty (e.g. a sheet prompt's guiding question). */
  placeholder?: string
  /** What the document may hold (map and pin descriptions are restricted, ADR-110). */
  profile?: EditorProfile
}) {
  const { t } = useTranslation()
  const toMessage = useErrorMessage()
  // Absent only where the editor is shown on its own (tests); then there's no library to refresh.
  const queryClient = useContext(QueryClientContext)
  const countUploads = useContext(UploadingContext)
  const [problem, setProblem] = useState('')
  const [uploading, setUploading] = useState(0)
  const [imageNotice, setImageNotice] = useState('')
  // The editor is built once; these refs keep its callbacks current.
  const latest = useRef({ onChange, onQuickCreate, t, placeholder, toMessage, queryClient, countUploads })
  useLayoutEffect(() => {
    latest.current = { onChange, onQuickCreate, t, placeholder, toMessage, queryClient, countUploads }
  })
  // How many uploads this editor has counted with its owner while mounted. Should it go away before
  // they're in the text, they're lost with it, so they stop counting.
  const counted = useRef<number | null>(null)
  useEffect(() => {
    counted.current = 0
    return () => {
      if (counted.current) latest.current.countUploads(-counted.current)
      counted.current = null
    }
  }, [])

  const status = uploading ? t('editor.image.uploading', { count: uploading }) : imageNotice

  const extensions = useMemo(
    () =>
      // TipTap needs its extensions at creation; these callbacks read the ref only when the
      // editor calls them, never during render.
      // eslint-disable-next-line react-hooks/refs
      buildExtensions({
        profile,
        placeholder: () => latest.current.placeholder ?? latest.current.t('editor.placeholder'),
        mention: {
          search: async (q, signal) => {
            const hits = await unwrap(
              fetchClient.GET('/api/v1/search', { params: { query: { q, limit: 8 } }, signal }),
            )
            return hits.map((hit) => ({
              id: hit.id,
              title: hit.title,
              ...(hit.summary ? { hint: hit.summary } : {}),
            }))
          },
          create: (title) => latest.current.onQuickCreate(title),
          notify: setProblem,
          labels: () => ({
            label: latest.current.t('editor.mention.label'),
            empty: latest.current.t('editor.mention.empty'),
            results: (count) => latest.current.t('editor.suggestions.results', { count }),
            create: (title) => latest.current.t('editor.mention.create', { title }),
            createFailed: (title) => latest.current.t('editor.mention.createFailed', { title }),
          }),
        },
        slash: {
          labels: () => ({
            label: latest.current.t('editor.slash.label'),
            empty: latest.current.t('editor.slash.empty'),
            results: (count) => latest.current.t('editor.suggestions.results', { count }),
            command: (key) => latest.current.t(`editor.slash.${key as SlashKey}`),
            hint: (key) => latest.current.t(`editor.slash.${key as SlashKey}Hint`),
          }),
        },
        image: {
          notify: (notice: ImageNotice) => {
            const current = latest.current
            switch (notice.kind) {
              case 'progress':
                setUploading(notice.uploading)
                if (counted.current !== null) {
                  current.countUploads(notice.uploading - counted.current)
                  counted.current = notice.uploading
                }
                break
              case 'inserted':
                setImageNotice(current.t('editor.image.inserted', { count: notice.count }))
                break
              case 'failed':
                setProblem(
                  current.t('editor.image.uploadFailed', {
                    name: notice.file.name,
                    reason: current.toMessage(notice.error).message,
                  }),
                )
                break
              case 'notImage':
                setProblem(current.t('editor.image.notImage'))
                break
              case 'placeLost':
                setProblem(current.t('editor.image.placeLost', { count: notice.count }))
                break
            }
          },
          // Only a DM edits, and never while viewing as a player, so the library is their own.
          uploaded: () => {
            const client = latest.current.queryClient
            if (client)
              void assetsChanged(client, scopeFor(client.getQueryData(meQueryOptions.queryKey), null))
          },
        },
      }),
    // The profile is fixed for an editor's life, like the rest of its schema.
    [profile],
  )

  const editor = useEditor({
    extensions,
    content: content ?? undefined,
    injectCSS: false,
    immediatelyRender: true,
    shouldRerenderOnTransaction: false,
    editorProps: {
      attributes: {
        'aria-labelledby': labelledBy,
        'aria-multiline': 'true',
        role: 'textbox',
        class: 'prose-codex editor-surface font-serif text-read',
      },
    },
    onUpdate: ({ editor: current }) => {
      setProblem('')
      setImageNotice('')
      latest.current.onChange(current.getJSON())
    },
  })

  return (
    <EditorEnvironmentContext.Provider value={env}>
      <div className="rounded-sm border border-control-border bg-surface">
        <Toolbar editor={editor} className={toolbarClassName} profile={profile} />
        {problem ? (
          <p role="alert" className="border-b border-line px-3 py-2 font-sans text-sm text-wax">
            {problem}
          </p>
        ) : null}
        <p
          role="status"
          className={status ? 'border-b border-line px-3 py-2 font-sans text-sm text-muted' : 'sr-only'}
        >
          {status}
        </p>
        <EditorContent editor={editor} />
      </div>
    </EditorEnvironmentContext.Provider>
  )
}

type SlashKey =
  | 'heading2'
  | 'heading3'
  | 'heading4'
  | 'bulletList'
  | 'orderedList'
  | 'blockquote'
  | 'table'
  | 'image'
  | 'horizontalRule'
  | 'secret'

function ToolButton({
  label,
  active,
  onClick,
  children,
  disabled,
}: {
  label: string
  active?: boolean
  onClick: () => void
  children: ReactNode
  disabled?: boolean
}) {
  return (
    <Button
      variant="ghost"
      size="icon"
      className={cn('size-8', active && 'bg-ink/10')}
      aria-label={label}
      aria-pressed={active}
      title={label}
      disabled={disabled}
      onMouseDown={(event) => event.preventDefault()}
      onClick={onClick}
    >
      {children}
    </Button>
  )
}

function Toolbar({
  editor,
  className,
  profile,
}: {
  editor: Editor
  className: string
  profile: EditorProfile
}) {
  const { t } = useTranslation()
  const [notice, setNotice] = useState('')
  const state = useEditorState({
    editor,
    selector: ({ editor: current }) => ({
      bold: current.isActive('bold'),
      italic: current.isActive('italic'),
      underline: current.isActive('underline'),
      strike: current.isActive('strike'),
      highlight: current.isActive('highlight'),
      link: current.isActive('link'),
      h2: current.isActive('heading', { level: 2 }),
      h3: current.isActive('heading', { level: 3 }),
      bullet: current.isActive('bulletList'),
      ordered: current.isActive('orderedList'),
      quote: current.isActive('blockquote'),
      secret: current.isActive('secretBlock'),
      canUndo: current.can().undo(),
      canRedo: current.can().redo(),
    }),
  })
  const chain = () => editor.chain().focus()

  const makeSecret = () => {
    if (state.secret) {
      setNotice(t('editor.secret.alreadySecret'))
      return
    }
    const done = chain().makeSecret().run()
    setNotice(done ? t('editor.secret.made') : t('editor.secret.cannot'))
  }

  return (
    <div
      role="toolbar"
      aria-label={t('editor.toolbar')}
      className={cn(
        'sticky z-10 flex flex-wrap items-center gap-0.5 border-b border-line bg-surface px-1 py-1',
        className,
      )}
    >
      <ToolButton label={t('editor.bold')} active={state.bold} onClick={() => chain().toggleBold().run()}>
        <Bold aria-hidden />
      </ToolButton>
      <ToolButton
        label={t('editor.italic')}
        active={state.italic}
        onClick={() => chain().toggleItalic().run()}
      >
        <Italic aria-hidden />
      </ToolButton>
      {profile === 'pin' ? null : (
        <>
          <ToolButton
            label={t('editor.underline')}
            active={state.underline}
            onClick={() => chain().toggleUnderline().run()}
          >
            <Underline aria-hidden />
          </ToolButton>
          <ToolButton
            label={t('editor.strike')}
            active={state.strike}
            onClick={() => chain().toggleStrike().run()}
          >
            <Strikethrough aria-hidden />
          </ToolButton>
          <ToolButton
            label={t('editor.highlight')}
            active={state.highlight}
            onClick={() => chain().toggleHighlight().run()}
          >
            <Highlighter aria-hidden />
          </ToolButton>
        </>
      )}
      <LinkButton editor={editor} active={state.link} />
      {profile === 'pin' ? null : (
        <BlockTools editor={editor} profile={profile} state={state} makeSecret={makeSecret} />
      )}
      <span className="ml-auto flex items-center gap-0.5">
        <ToolButton label={t('editor.undo')} disabled={!state.canUndo} onClick={() => chain().undo().run()}>
          <Undo2 aria-hidden />
        </ToolButton>
        <ToolButton label={t('editor.redo')} disabled={!state.canRedo} onClick={() => chain().redo().run()}>
          <Redo2 aria-hidden />
        </ToolButton>
      </span>
      <span role="status" className="sr-only">
        {notice}
      </span>
    </div>
  )
}

/** Headings, lists, quotes, images and secrets: everything but the pin profile's inline tools. */
function BlockTools({
  editor,
  profile,
  state,
  makeSecret,
}: {
  editor: Editor
  profile: EditorProfile
  state: { h2: boolean; h3: boolean; bullet: boolean; ordered: boolean; quote: boolean }
  makeSecret: () => void
}) {
  const { t } = useTranslation()
  const chain = () => editor.chain().focus()
  return (
    <>
      <span className="mx-1 h-5 w-px bg-line" aria-hidden />
      <ToolButton
        label={t('editor.heading2')}
        active={state.h2}
        onClick={() => chain().toggleHeading({ level: 2 }).run()}
      >
        <Heading2 aria-hidden />
      </ToolButton>
      <ToolButton
        label={t('editor.heading3')}
        active={state.h3}
        onClick={() => chain().toggleHeading({ level: 3 }).run()}
      >
        <Heading3 aria-hidden />
      </ToolButton>
      <ToolButton
        label={t('editor.bulletList')}
        active={state.bullet}
        onClick={() => chain().toggleBulletList().run()}
      >
        <List aria-hidden />
      </ToolButton>
      <ToolButton
        label={t('editor.orderedList')}
        active={state.ordered}
        onClick={() => chain().toggleOrderedList().run()}
      >
        <ListOrdered aria-hidden />
      </ToolButton>
      <ToolButton
        label={t('editor.blockquote')}
        active={state.quote}
        onClick={() => chain().toggleBlockquote().run()}
      >
        <Quote aria-hidden />
      </ToolButton>
      {profile === 'full' ? (
        <ToolButton label={t('editor.image.insert')} onClick={() => chooseImages(editor)}>
          <ImagePlus aria-hidden />
        </ToolButton>
      ) : null}
      <span className="mx-1 h-5 w-px bg-line" aria-hidden />
      <Button
        variant="ghost"
        size="sm"
        className="text-wax"
        onMouseDown={(event) => event.preventDefault()}
        onClick={makeSecret}
      >
        <Lock aria-hidden />
        {t('editor.makeSecret')}
      </Button>
    </>
  )
}

function LinkButton({ editor, active }: { editor: Editor; active: boolean }) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [href, setHref] = useState('')
  const [invalid, setInvalid] = useState(false)

  const onOpenChange = (next: boolean) => {
    if (next) {
      setHref(String(editor.getAttributes('link').href ?? ''))
      setInvalid(false)
    }
    setOpen(next)
  }

  const submit = (event: FormEvent) => {
    event.preventDefault()
    const value = href.trim()
    if (!value) {
      editor.chain().focus().extendMarkRange('link').unsetLink().run()
      setOpen(false)
      return
    }
    if (!SAFE_LINK.test(value)) {
      setInvalid(true)
      return
    }
    editor.chain().focus().extendMarkRange('link').setLink({ href: value }).run()
    setOpen(false)
  }

  return (
    <Popover.Root open={open} onOpenChange={onOpenChange}>
      <Popover.Trigger asChild>
        <Button
          variant="ghost"
          size="icon"
          className={cn('size-8', active && 'bg-ink/10')}
          aria-label={t('editor.link')}
          aria-pressed={active}
          title={t('editor.link')}
          onMouseDown={(event) => event.preventDefault()}
        >
          <Link2 aria-hidden />
        </Button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content
          sideOffset={6}
          className="z-50 w-80 rounded-md border border-line bg-surface p-3 text-ink shadow-popover data-[state=open]:animate-fade-in"
        >
          <form onSubmit={submit} className="flex flex-col gap-2" noValidate>
            <label className="flex flex-col gap-1 text-sm font-medium">
              {t('editor.linkAddress')}
              <input
                className="h-9 rounded-sm border border-control-border bg-surface px-2 text-sm font-normal"
                value={href}
                type="url"
                inputMode="url"
                placeholder="https://"
                aria-invalid={invalid || undefined}
                aria-describedby={invalid ? 'link-error' : undefined}
                onChange={(event) => {
                  setHref(event.target.value)
                  setInvalid(false)
                }}
              />
            </label>
            {invalid ? (
              <p id="link-error" className="text-sm text-wax">
                {t('editor.linkInvalid')}
              </p>
            ) : null}
            <div className="flex justify-end gap-2">
              <Button type="submit" variant="primary" size="sm">
                {href.trim() ? t('editor.linkApply') : t('editor.linkRemove')}
              </Button>
            </div>
          </form>
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  )
}
