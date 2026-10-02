import { Extension, mergeAttributes, Node, type Editor, type Range } from '@tiptap/core'
import { PluginKey, type Transaction } from '@tiptap/pm/state'
import { NodeViewWrapper, ReactNodeViewRenderer, ReactRenderer, type ReactNodeViewProps } from '@tiptap/react'
import { Suggestion, type SuggestionOptions, type SuggestionProps } from '@tiptap/suggestion'
import {
  FilePlus,
  FileText,
  Heading2,
  Heading3,
  Heading4,
  ImagePlus,
  List,
  ListOrdered,
  Lock,
  Minus,
  Quote,
  Table,
} from 'lucide-react'
import { type ReactNode, type Ref, useId, useImperativeHandle, useLayoutEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { cn } from '@/lib/cn'

import { useEditorEnvironment } from './context'
import { chooseImages } from './image'

// ---- the popup list ---------------------------------------------------------------------------

export interface SuggestionEntry {
  key: string
  label: string
  hint?: string | undefined
  icon: ReactNode
}

export interface SuggestionListHandle {
  onKeyDown: (event: KeyboardEvent) => boolean
}

interface ListLabels {
  label: string
  empty: string
  results: (count: number) => string
}

interface SuggestionListProps extends Omit<ListLabels, 'results'> {
  ref?: Ref<SuggestionListHandle>
  entries: SuggestionEntry[]
  results: string
  /** The editor's element: it keeps focus and points at the active option. */
  owner: HTMLElement
  onPick: (index: number) => void
}

/** The popup list for mentions and the slash menu, driven from the editor's keyboard. */
function SuggestionList({ ref, entries, label, empty, results, owner, onPick }: SuggestionListProps) {
  const listId = useId()
  const [selected, setSelected] = useState(0)
  const [shownFor, setShownFor] = useState(entries)
  // Start from the top whenever the entries change (derived during render).
  if (shownFor !== entries) {
    setShownFor(entries)
    setSelected(0)
  }
  const optionId = (index: number) => `${listId}-option-${index}`
  const active = selected < entries.length ? selected : undefined

  // Focus stays in the editor, so the editor names the list and its active option.
  useLayoutEffect(() => {
    if (active === undefined) {
      owner.removeAttribute('aria-controls')
      owner.removeAttribute('aria-activedescendant')
    } else {
      owner.setAttribute('aria-controls', listId)
      owner.setAttribute('aria-activedescendant', optionId(active))
    }
  })
  useLayoutEffect(
    () => () => {
      owner.removeAttribute('aria-controls')
      owner.removeAttribute('aria-activedescendant')
    },
    [owner],
  )

  useImperativeHandle(ref, () => ({
    onKeyDown: (event) => {
      if (entries.length === 0) return false
      if (event.key === 'ArrowDown') {
        setSelected((current) => (current + 1) % entries.length)
        return true
      }
      if (event.key === 'ArrowUp') {
        setSelected((current) => (current + entries.length - 1) % entries.length)
        return true
      }
      if (event.key === 'Enter' || event.key === 'Tab') {
        onPick(selected)
        return true
      }
      return false
    },
  }))

  return (
    <div className="flex max-h-72 w-72 flex-col overflow-y-auto rounded-md border border-line bg-surface p-1 font-sans text-sm text-ink shadow-popover">
      <p role="status" className="sr-only">
        {entries.length ? results : empty}
      </p>
      {entries.length === 0 ? (
        <p className="px-2 py-1.5 text-muted" aria-hidden>
          {empty}
        </p>
      ) : (
        <div role="listbox" id={listId} aria-label={label} className="flex flex-col">
          {entries.map((entry, entryIndex) => (
            <button
              key={entry.key}
              id={optionId(entryIndex)}
              type="button"
              role="option"
              tabIndex={-1}
              aria-selected={entryIndex === selected}
              className={cn(
                'flex items-start gap-2 rounded-sm px-2 py-1.5 text-left [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0',
                entryIndex === selected && 'bg-ink/8',
              )}
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => onPick(entryIndex)}
            >
              {entry.icon}
              <span className="min-w-0">
                <span className="block truncate">{entry.label}</span>
                {entry.hint ? <span className="block truncate text-xs text-muted">{entry.hint}</span> : null}
              </span>
            </button>
          ))}
        </div>
      )}
    </div>
  )
}

/** Wires a suggestion plugin to the React list, positioned by TipTap's floating-ui `mount`. */
function listRenderer<I>(
  toEntries: (items: I[]) => SuggestionEntry[],
  labels: () => ListLabels,
): NonNullable<SuggestionOptions<I, I>['render']> {
  return () => {
    let renderer: ReactRenderer<SuggestionListHandle, SuggestionListProps> | null = null
    let unmount: (() => void) | null = null
    const propsFor = (props: SuggestionProps<I, I>): SuggestionListProps => {
      const { results, ...rest } = labels()
      return {
        entries: toEntries(props.items),
        ...rest,
        results: results(props.items.length),
        owner: props.editor.view.dom,
        onPick: (picked) => {
          const item = props.items[picked]
          if (item !== undefined) props.command(item)
        },
      }
    }
    return {
      onStart: (props) => {
        renderer = new ReactRenderer(SuggestionList, {
          editor: props.editor,
          props: propsFor(props),
          className: 'suggestion-popup',
        })
        unmount = props.mount(renderer.element)
      },
      onUpdate: (props) => renderer?.updateProps(propsFor(props)),
      onKeyDown: ({ event }) => (event.key === 'Escape' ? false : (renderer?.ref?.onKeyDown(event) ?? false)),
      onExit: () => {
        unmount?.()
        renderer?.destroy()
        renderer = null
        unmount = null
      },
    }
  }
}

// ---- page mentions ----------------------------------------------------------------------------

export interface MentionHit {
  id: string
  title: string
  hint?: string
}

export type MentionItem = { kind: 'page'; hit: MentionHit } | { kind: 'create'; title: string }

/** Page titles are at most this long (the server's limit), so longer queries offer no create. */
const MAX_TITLE = 200

export interface PageMentionOptions {
  /** Pages matching the query that the author can see. */
  search: (query: string, signal: AbortSignal) => Promise<MentionHit[]>
  /** Quick-creates a page (DM-only, never copying an audience) and returns it. */
  create: (title: string) => Promise<MentionHit>
  /** Tells the author something went wrong (the editor shows it). */
  notify: (message: string) => void
  labels: () => ListLabels & { create: (title: string) => string; createFailed: (title: string) => string }
}

/** The picker's entries: the matching pages, then "create" unless a page has exactly that title. */
export function mentionItems(query: string, hits: MentionHit[]): MentionItem[] {
  const title = query.trim()
  const items: MentionItem[] = hits.map((hit) => ({ kind: 'page', hit }))
  const exact = hits.some((hit) => hit.title.toLowerCase() === title.toLowerCase())
  if (title && !exact && title.length <= MAX_TITLE) items.push({ kind: 'create', title })
  return items
}

function mentionContent(page: MentionHit) {
  return [
    { type: 'pageMention', attrs: { pageId: page.id, label: page.title } },
    { type: 'text', text: ' ' },
  ]
}

/**
 * Quick-creates a page and mentions it where its title was typed. The typed trigger goes first,
 * which closes the picker (so a second Enter can't create a second page). The position follows
 * whatever is typed while the request runs, and a failure puts the typed text back.
 */
async function quickCreate(editor: Editor, range: Range, title: string, options: PageMentionOptions) {
  const typed = editor.state.doc.textBetween(range.from, range.to)
  editor.chain().focus().deleteRange(range).run()
  let at = range.from
  const follow = ({ transaction }: { transaction: Transaction }) => {
    at = transaction.mapping.map(at, -1)
  }
  editor.on('transaction', follow)
  try {
    const page = await options.create(title)
    if (editor.isDestroyed) return
    const { selection } = editor.state
    const cursorHere = selection.empty && selection.from === at
    editor.commands.insertContentAt(at, mentionContent(page), { updateSelection: cursorHere })
  } catch {
    if (editor.isDestroyed) return
    editor.commands.insertContentAt(at, { type: 'text', text: typed }, { updateSelection: false })
    options.notify(options.labels().createFailed(title))
  } finally {
    editor.off('transaction', follow)
  }
}

/**
 * A mention of a page (SPEC §5.2): `pageId` plus the `label` as inserted, which is what renders.
 * `@` and `[[` open the same viewer-filtered picker, which can also quick-create a page.
 */
export const PageMention = Node.create<PageMentionOptions>({
  name: 'pageMention',
  group: 'inline',
  inline: true,
  atom: true,
  selectable: false,

  addOptions() {
    return {
      search: () => Promise.resolve([]),
      create: () => Promise.reject(new Error('quick-create is not configured')),
      notify: () => undefined,
      labels: () => ({
        label: '',
        empty: '',
        results: (count) => String(count),
        create: (title) => title,
        createFailed: (title) => title,
      }),
    }
  },

  addAttributes() {
    return {
      pageId: {
        default: null,
        parseHTML: (element) => element.getAttribute('data-page-id'),
        renderHTML: (attributes) => ({ 'data-page-id': String(attributes.pageId ?? '') }),
      },
      label: {
        default: '',
        parseHTML: (element) => element.getAttribute('data-label') ?? element.textContent ?? '',
        renderHTML: (attributes) => ({ 'data-label': String(attributes.label ?? '') }),
      },
    }
  },

  parseHTML() {
    return [{ tag: 'span[data-page-mention]' }]
  },

  renderHTML({ node, HTMLAttributes }) {
    return [
      'span',
      mergeAttributes(HTMLAttributes, { 'data-page-mention': '', class: 'mention' }),
      String(node.attrs.label),
    ]
  },

  renderText({ node }) {
    return String(node.attrs.label)
  },

  addNodeView() {
    return ReactNodeViewRenderer(MentionView, { as: 'span' })
  },

  addProseMirrorPlugins() {
    const options = this.options
    const make = (key: string, char: string, allowSpaces: boolean) =>
      Suggestion<MentionItem, MentionItem>({
        editor: this.editor,
        pluginKey: new PluginKey(key),
        char,
        allowSpaces,
        // `[[Title]]` is finished once it's closed: the picker stops there.
        allow: ({ state, range }) => !state.doc.textBetween(range.from, range.to).includes(']]'),
        items: async ({ query, signal }) => {
          const hits = query.trim() ? await options.search(query.trim(), signal).catch(() => []) : []
          return mentionItems(query, hits)
        },
        command: ({ editor, range, props }) => {
          if (props.kind === 'page') {
            editor.chain().focus().insertContentAt(range, mentionContent(props.hit)).run()
            return
          }
          void quickCreate(editor, range, props.title, options)
        },
        render: listRenderer<MentionItem>(
          (items) =>
            items.map((item) =>
              item.kind === 'page'
                ? {
                    key: item.hit.id,
                    label: item.hit.title,
                    hint: item.hit.hint,
                    icon: <FileText aria-hidden />,
                  }
                : {
                    key: 'create',
                    label: options.labels().create(item.title),
                    icon: <FilePlus aria-hidden />,
                  },
            ),
          options.labels,
        ),
      })
    return [make('pageMentionAt', '@', false), make('pageMentionBrackets', '[[', true)]
  },
})

function MentionView({ node }: ReactNodeViewProps) {
  const { t } = useTranslation()
  const env = useEditorEnvironment()
  const status = env.mentionStatus.get(String(node.attrs.pageId))
  return (
    <NodeViewWrapper
      as="span"
      className={cn(
        'mention',
        (status === 'deleted' || status === 'missing') && 'mention-dead',
        status === 'narrower' && 'mention-narrower',
      )}
      title={status && status !== 'ok' ? t(`mention.${status}`) : undefined}
    >
      {String(node.attrs.label)}
    </NodeViewWrapper>
  )
}

// ---- slash commands ---------------------------------------------------------------------------

export interface SlashCommand {
  key: string
  icon: ReactNode
  run: (editor: Editor, range: Range) => void
}

const SLASH_COMMANDS: SlashCommand[] = [
  {
    key: 'heading2',
    icon: <Heading2 aria-hidden />,
    run: (e, r) => e.chain().focus().deleteRange(r).setNode('heading', { level: 2 }).run(),
  },
  {
    key: 'heading3',
    icon: <Heading3 aria-hidden />,
    run: (e, r) => e.chain().focus().deleteRange(r).setNode('heading', { level: 3 }).run(),
  },
  {
    key: 'heading4',
    icon: <Heading4 aria-hidden />,
    run: (e, r) => e.chain().focus().deleteRange(r).setNode('heading', { level: 4 }).run(),
  },
  {
    key: 'bulletList',
    icon: <List aria-hidden />,
    run: (e, r) => e.chain().focus().deleteRange(r).toggleBulletList().run(),
  },
  {
    key: 'orderedList',
    icon: <ListOrdered aria-hidden />,
    run: (e, r) => e.chain().focus().deleteRange(r).toggleOrderedList().run(),
  },
  {
    key: 'blockquote',
    icon: <Quote aria-hidden />,
    run: (e, r) => e.chain().focus().deleteRange(r).toggleBlockquote().run(),
  },
  {
    key: 'table',
    icon: <Table aria-hidden />,
    run: (e, r) =>
      e.chain().focus().deleteRange(r).insertTable({ rows: 3, cols: 3, withHeaderRow: true }).run(),
  },
  {
    key: 'image',
    icon: <ImagePlus aria-hidden />,
    run: (e, r) => {
      e.chain().focus().deleteRange(r).run()
      chooseImages(e, r.from)
    },
  },
  {
    key: 'horizontalRule',
    icon: <Minus aria-hidden />,
    run: (e, r) => e.chain().focus().deleteRange(r).setHorizontalRule().run(),
  },
  {
    key: 'secret',
    icon: <Lock aria-hidden />,
    run: (e, r) => e.chain().focus().deleteRange(r).makeSecret().run(),
  },
]

export interface SlashOptions {
  labels: () => ListLabels & {
    command: (key: string) => string
    hint: (key: string) => string
  }
  /** Commands this editor doesn't offer (e.g. `image` in map descriptions). */
  exclude: readonly string[]
}

/** The slash commands whose key or (translated) name contains the query. */
export function slashItems(
  query: string,
  name: (key: string) => string,
  exclude: readonly string[] = [],
): SlashCommand[] {
  const needle = query.toLowerCase()
  return SLASH_COMMANDS.filter(
    (command) =>
      !exclude.includes(command.key) &&
      (command.key.toLowerCase().includes(needle) || name(command.key).toLowerCase().includes(needle)),
  )
}

/** The slash menu (SPEC §5.2): `/secret`, headings, lists, table, image and more. */
export const SlashCommands = Extension.create<SlashOptions>({
  name: 'slashCommands',

  addOptions() {
    return {
      labels: () => ({
        label: '',
        empty: '',
        results: (count) => String(count),
        command: (key) => key,
        hint: () => '',
      }),
      exclude: [],
    }
  },

  addProseMirrorPlugins() {
    const options = this.options
    return [
      Suggestion<SlashCommand, SlashCommand>({
        editor: this.editor,
        pluginKey: new PluginKey('slashCommands'),
        char: '/',
        items: ({ query }) => slashItems(query, options.labels().command, options.exclude),
        command: ({ editor, range, props }) => props.run(editor, range),
        render: listRenderer<SlashCommand>(
          (items) =>
            items.map((item) => ({
              key: item.key,
              label: options.labels().command(item.key),
              hint: options.labels().hint(item.key),
              icon: item.icon,
            })),
          options.labels,
        ),
      }),
    ]
  },
})
