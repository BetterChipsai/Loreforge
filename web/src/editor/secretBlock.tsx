import { mergeAttributes, Node } from '@tiptap/core'
import { Plugin, PluginKey, type Transaction } from '@tiptap/pm/state'
import {
  NodeViewContent,
  NodeViewWrapper,
  ReactNodeViewRenderer,
  type ReactNodeViewProps,
} from '@tiptap/react'
import { Eye, Lock, Unlock } from 'lucide-react'
import { Popover } from 'radix-ui'
import { useTranslation } from 'react-i18next'

import type { Audience } from '@/api/content'
import { AudienceControl, SealLabel } from '@/components/audience'
import { Button } from '@/components/ui/button'
import { ALL_PLAYERS, DM_ONLY, intersectAudience } from '@/lib/audience'
import { randomId } from '@/lib/uuid'

import { useEditorEnvironment } from './context'

declare module '@tiptap/core' {
  interface Commands<ReturnType> {
    secretBlock: {
      /** Wraps the selected blocks in a secret block, DM-only unless told otherwise (INV-6). */
      makeSecret: (attrs?: { audience?: Audience; label?: string | null }) => ReturnType
      /** Turns the secret block around the selection back into ordinary content. */
      unwrapSecret: () => ReturnType
    }
  }
}

function parseAudience(value: string | null): Audience {
  if (!value) return DM_ONLY
  try {
    const parsed = JSON.parse(value) as Audience
    if (parsed.kind === 'dm' || parsed.kind === 'allPlayers') return parsed
    if (parsed.kind === 'players' && Array.isArray(parsed.players)) return parsed
  } catch {
    // Fall through to the safe default.
  }
  return DM_ONLY
}

/**
 * A block of content with its own audience (SPEC §5.2). It sits only at the top level of a
 * document (its group, `secret`, is only allowed by the document node), so blocks never nest.
 * It is isolating: Backspace or Delete at its edge never moves text across the seal or joins two
 * blocks, since either would change who sees that text without an explicit reveal (INV-6).
 */
export const SecretBlock = Node.create({
  name: 'secretBlock',
  group: 'secret',
  content: 'block+',
  defining: true,
  isolating: true,

  addAttributes() {
    return {
      id: {
        default: null,
        parseHTML: (element) => element.getAttribute('data-secret-id'),
        renderHTML: (attributes) => (attributes.id ? { 'data-secret-id': String(attributes.id) } : {}),
      },
      audience: {
        default: DM_ONLY,
        parseHTML: (element) => parseAudience(element.getAttribute('data-audience')),
        renderHTML: (attributes) => ({ 'data-audience': JSON.stringify(attributes.audience ?? DM_ONLY) }),
      },
      label: {
        default: null,
        parseHTML: (element) => element.getAttribute('data-label'),
        renderHTML: (attributes) => (attributes.label ? { 'data-label': String(attributes.label) } : {}),
      },
    }
  },

  parseHTML() {
    return [{ tag: 'section[data-secret-block]' }]
  },

  renderHTML({ HTMLAttributes }) {
    return ['section', mergeAttributes(HTMLAttributes, { 'data-secret-block': '' }), 0]
  },

  addNodeView() {
    return ReactNodeViewRenderer(SecretBlockView)
  },

  addCommands() {
    return {
      makeSecret:
        (attrs) =>
        ({ commands }) =>
          commands.wrapIn(this.name, {
            id: randomId(),
            audience: attrs?.audience ?? DM_ONLY,
            label: attrs?.label ?? null,
          }),
      unwrapSecret:
        () =>
        ({ state, tr, dispatch }) => {
          const { $from } = state.selection
          for (let depth = $from.depth; depth > 0; depth--) {
            const node = $from.node(depth)
            if (node.type.name === this.name) {
              const pos = $from.before(depth)
              if (dispatch) tr.replaceWith(pos, pos + node.nodeSize, node.content)
              return true
            }
          }
          return false
        },
    }
  },

  addProseMirrorPlugins() {
    return [uniqueSecretIds]
  },
})

/**
 * Gives every secret block a stable id, and a fresh one to a copy (e.g. after paste), so the
 * server can tell a widened block from a new one when restoring revisions.
 */
const uniqueSecretIds = new Plugin({
  key: new PluginKey('secretBlockIds'),
  appendTransaction(transactions, _old, state) {
    if (!transactions.some((transaction) => transaction.docChanged)) return null
    const seen = new Set<string>()
    let tr: Transaction | null = null
    state.doc.forEach((node, offset) => {
      if (node.type.name !== 'secretBlock') return
      const id = typeof node.attrs.id === 'string' ? node.attrs.id : null
      if (id && !seen.has(id)) {
        seen.add(id)
        return
      }
      const fresh = randomId()
      seen.add(fresh)
      tr ??= state.tr
      tr.setNodeMarkup(offset, undefined, { ...node.attrs, id: fresh })
    })
    return tr
  },
})

function SecretBlockView({ node, updateAttributes, editor, getPos }: ReactNodeViewProps) {
  const { t } = useTranslation()
  const env = useEditorEnvironment()
  const audience = (node.attrs.audience as Audience | null) ?? DM_ONLY
  // Computed from the draft, not the last save, so it follows every change at once (INV-3).
  const effective = env.pageEffective ? intersectAudience(audience, env.pageEffective) : undefined
  const label = typeof node.attrs.label === 'string' ? node.attrs.label : ''

  // Replaces the whole block with its content: the text stays, the seal goes.
  const unwrap = () => {
    const pos = getPos()
    if (typeof pos !== 'number') return
    editor
      .chain()
      .focus()
      .command(({ tr }) => {
        tr.replaceWith(pos, pos + node.nodeSize, node.content)
        return true
      })
      .run()
  }

  return (
    <NodeViewWrapper as="section" className="seal my-4" data-secret-block="">
      <div
        contentEditable={false}
        className="mb-1 flex flex-wrap items-center justify-between gap-2 font-sans"
      >
        <SealLabel audience={audience} effective={effective} names={env.names} label={label || null} />
        <div className="flex flex-wrap items-center gap-1">
          <Popover.Root>
            <Popover.Trigger asChild>
              <Button variant="ghost" size="sm">
                <Lock aria-hidden />
                {t('editor.secret.audience')}
              </Button>
            </Popover.Trigger>
            <Popover.Portal>
              <Popover.Content
                align="end"
                sideOffset={6}
                className="z-50 flex max-h-(--radix-popover-content-available-height) w-80 flex-col gap-3 overflow-y-auto rounded-md border border-line bg-surface p-4 text-ink shadow-popover data-[state=open]:animate-fade-in"
              >
                <AudienceControl
                  legend={t('editor.secret.whoSees')}
                  value={audience}
                  players={env.players}
                  effective={effective}
                  onChange={(next) => updateAttributes({ audience: next })}
                />
                <label className="flex flex-col gap-1 text-sm font-medium">
                  {t('editor.secret.label')}
                  <input
                    className="h-9 rounded-sm border border-control-border bg-surface px-2 text-sm font-normal"
                    value={label}
                    maxLength={100}
                    placeholder={t('editor.secret.labelPlaceholder')}
                    onChange={(event) => updateAttributes({ label: event.target.value || null })}
                  />
                </label>
              </Popover.Content>
            </Popover.Portal>
          </Popover.Root>
          {audience.kind !== 'allPlayers' ? (
            <Button variant="ghost" size="sm" onClick={() => updateAttributes({ audience: ALL_PLAYERS })}>
              <Eye aria-hidden />
              {t('reveal.toAll')}
            </Button>
          ) : null}
          <Button variant="ghost" size="sm" onClick={unwrap}>
            <Unlock aria-hidden />
            {t('editor.secret.remove')}
          </Button>
        </div>
      </div>
      <NodeViewContent />
    </NodeViewWrapper>
  )
}
