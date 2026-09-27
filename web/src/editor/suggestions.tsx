import { Extension, mergeAttributes, Node, type Editor, type Range } from '@tiptap/core'
import { PluginKey } from '@tiptap/pm/state'
import { NodeViewWrapper, ReactNodeViewRenderer, ReactRenderer, type ReactNodeViewProps } from '@tiptap/react'
import { Suggestion, type SuggestionOptions, type SuggestionProps } from '@tiptap/suggestion'
import {
  FilePlus,
  FileText,
  Heading2,
  Heading3,
  Heading4,
  List,
  ListOrdered,
  Lock,
  Minus,
  Quote,
  Table,
} from 'lucide-react'
import { type ReactNode, type Ref, useImperativeHandle, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { cn } from '@/lib/cn'

import { useEditorEnvironment } from './context'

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

interface SuggestionListProps {
  ref?: Ref<SuggestionListHandle>
  entries: SuggestionEntry[]
  label: string
  empty: string
  onPick: (index: number) => void
}

/** The popup list for mentions and the slash menu, driven from the editor's keyboard. */
function SuggestionList({ ref, entries, label, empty, onPick }: SuggestionListProps) {
  const [selected, setSelected] = useState(0)
  const [shownFor, setShownFor] = useState(entries)
  // Start from the top whenever the entries change (derived during render).
  if (shownFor !== entries) {
    setShownFor(entries)
    setSelected(0)
  }

  useImperativeHandle(ref, () => ({
    onKeyDown: (event) => {
      if (entries.length === 0) return false
      if (event.key === 'ArrowDown') {
        setSelected((index) => (index + 1) % entries.length)
        return true
      }
      if (event.key === 'ArrowUp') {
        setSelected((index) => (index + entries.length - 1) % entries.length)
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
    <div
      role="listbox"
      aria-label={label}
      className="flex max-h-72 w-72 flex-col overflow-y-auto rounded-md border border-line bg-surface p-1 font-sans text-sm text-ink shadow-popover"
    >
      {entries.length === 0 ? <p className="px-2 py-1.5 text-muted">{empty}</p> : null}
      {entries.map((entry, index) => (
        <button
          key={entry.key}
          type="button"
          role="option"
          aria-selected={index === selected}
          className={cn(
            'flex items-start gap-2 rounded-sm px-2 py-1.5 text-left [&_svg]:mt-0.5 [&_svg]:size-4 [&_svg]:shrink-0',
            index === selected && 'bg-ink/8',
          )}
          onMouseDown={(event) => event.preventDefault()}
          onClick={() => onPick(index)}
        >
          {entry.icon}
          <span className="min-w-0">
            <span className="block truncate">{entry.label}</span>
            {entry.hint ? <span className="block truncate text-xs text-muted">{entry.hint}</span> : null}
          </span>
        </button>
      ))}
    </div>
  )
}

/** Wires a suggestion plugin to the React list, positioned by TipTap's floating-ui `mount`. */
function listRenderer<I>(
  toEntries: (items: I[]) => SuggestionEntry[],
  labels: () => { label: string; empty: string },
): NonNullable<SuggestionOptions<I, I>['render']> {
  return () => {
    let renderer: ReactRenderer<SuggestionListHandle, SuggestionListProps> | null = null
    let unmount: (() => void) | null = null
    const propsFor = (props: SuggestionProps<I, I>): SuggestionListProps => ({
      entries: toEntries(props.items),
      ...labels(),
      onPick: (index) => {
        const item = props.items[index]
        if (item !== undefined) props.command(item)
      },
    })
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

type MentionItem = { kind: 'page'; hit: MentionHit } | { kind: 'create'; title: string }

export interface PageMentionOptions {
  /** Pages matching the query that the author can see. */
  search: (query: string, signal: AbortSignal) => Promise<MentionHit[]>
  /** Quick-creates a page (DM-only, never copying an audience) and returns it. */
  create: (title: string) => Promise<MentionHit>
  labels: () => { label: string; empty: string; create: (title: string) => string }
}

function insertMention(editor: Editor, range: Range, page: MentionHit) {
  editor
    .chain()
    .focus()
    .insertContentAt(range, [
      { type: 'pageMention', attrs: { pageId: page.id, label: page.title } },
      { type: 'text', text: ' ' },
    ])
    .run()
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
      labels: () => ({ label: '', empty: '', create: (title) => title }),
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
        items: async ({ query, signal }) => {
          const hits = query.trim() ? await options.search(query.trim(), signal).catch(() => []) : []
          const items: MentionItem[] = hits.map((hit) => ({ kind: 'page', hit }))
          const exact = hits.some((hit) => hit.title.toLowerCase() === query.trim().toLowerCase())
          if (query.trim() && !exact) items.push({ kind: 'create', title: query.trim() })
          return items
        },
        command: ({ editor, range, props }) => {
          if (props.kind === 'page') {
            insertMention(editor, range, props.hit)
            return
          }
          void options.create(props.title).then((page) => insertMention(editor, range, page))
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

interface SlashCommand {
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
  labels: () => {
    label: string
    empty: string
    command: (key: string) => string
    hint: (key: string) => string
  }
}

/** The slash menu (SPEC §5.2): `/secret`, headings, lists, table and more. */
export const SlashCommands = Extension.create<SlashOptions>({
  name: 'slashCommands',

  addOptions() {
    return { labels: () => ({ label: '', empty: '', command: (key) => key, hint: () => '' }) }
  },

  addProseMirrorPlugins() {
    const options = this.options
    return [
      Suggestion<SlashCommand, SlashCommand>({
        editor: this.editor,
        pluginKey: new PluginKey('slashCommands'),
        char: '/',
        items: ({ query }) => {
          const labels = options.labels()
          const needle = query.toLowerCase()
          return SLASH_COMMANDS.filter(
            (command) =>
              command.key.toLowerCase().includes(needle) ||
              labels.command(command.key).toLowerCase().includes(needle),
          )
        },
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
