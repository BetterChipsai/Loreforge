import { type Editor, type EditorEvents, mergeAttributes, Node } from '@tiptap/core'
import { type DOMOutputSpec, Fragment, type Node as ProseMirrorNode, Slice } from '@tiptap/pm/model'
import { NodeSelection, Plugin, PluginKey, TextSelection, type Transaction } from '@tiptap/pm/state'
import { dropPoint } from '@tiptap/pm/transform'
import type { EditorView } from '@tiptap/pm/view'
import { NodeViewWrapper, ReactNodeViewRenderer, type ReactNodeViewProps } from '@tiptap/react'
import { ImageOff, Trash2 } from 'lucide-react'
import {
  type ComponentProps,
  type FocusEvent,
  type KeyboardEvent,
  useEffect,
  useId,
  useRef,
  useState,
} from 'react'
import { useTranslation } from 'react-i18next'

import { type AssetView, assetUrl, IMAGE_TYPES, isImageFile, uploadAsset } from '@/api/assets'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/cn'

import {
  IMAGE_SIZE_CLASS,
  IMAGE_SIZES,
  type ImageSize,
  isAssetId,
  isImageSize,
  MAX_IMAGE_TEXT,
} from './imageLayout'

declare module '@tiptap/core' {
  interface Commands<ReturnType> {
    image: {
      /** Inserts an uploaded image as a block at the selection. */
      insertImage: (attrs: {
        assetId: string
        alt?: string | null
        caption?: string | null
        size?: ImageSize
      }) => ReturnType
    }
  }
}

const NAME = 'image'

/** How the author's image files fare, for the editor to show. */
export type ImageNotice =
  /** How many images are still uploading: 0 once all are done. */
  | { kind: 'progress'; uploading: number }
  | { kind: 'inserted'; count: number }
  /** The first file the server refused; the others still went in. */
  | { kind: 'failed'; file: File; error: unknown }
  /** The secret block the images were going into is gone, so they were left out. */
  | { kind: 'placeLost'; count: number }
  /** Some files weren't images the server takes, so they were left out. */
  | { kind: 'notImage' }

export interface ImageOptions {
  /** Tells the author how their files fare (the editor shows it). */
  notify: (notice: ImageNotice) => void
  /** Called for every image stored (the editor refreshes the image library). */
  uploaded: (asset: AssetView) => void
  /** Asks the author for image files; none if they cancel. */
  pickFiles: () => Promise<File[]>
}

/** Control characters (a pasted tab or line break) read as a space, as on the server. */
function spaced(value: string): string {
  return value.replace(/\p{Cc}+/gu, ' ')
}

/** One line of at most the server's length: a pasted figure could carry anything. */
function oneLine(value: string | null): string | null {
  if (!value) return null
  return Array.from(spaced(value)).slice(0, MAX_IMAGE_TEXT).join('') || null
}

/**
 * An uploaded image (SPEC §5.2, ADR-108): a block with `assetId`, `alt`, `caption` and `size`. It
 * may stand wherever a block may, so in secret blocks, lists, quotes and table cells too. Image
 * files that are pasted or dropped are uploaded and inserted where they land; `/image` opens the
 * file chooser.
 */
export const ImageBlock = Node.create<ImageOptions>({
  name: NAME,
  group: 'block',
  atom: true,
  draggable: true,
  selectable: true,

  addOptions() {
    return {
      notify: () => undefined,
      uploaded: () => undefined,
      pickFiles: pickImageFiles,
    }
  },

  addAttributes() {
    return {
      assetId: {
        default: null,
        parseHTML: (element) => element.getAttribute('data-asset-id'),
        renderHTML: (attributes) =>
          attributes.assetId ? { 'data-asset-id': String(attributes.assetId) } : {},
      },
      alt: {
        default: null,
        parseHTML: (element) => oneLine(element.getAttribute('data-alt')),
        renderHTML: (attributes) => (attributes.alt ? { 'data-alt': String(attributes.alt) } : {}),
      },
      caption: {
        default: null,
        parseHTML: (element) => oneLine(element.getAttribute('data-caption')),
        renderHTML: (attributes) =>
          attributes.caption ? { 'data-caption': String(attributes.caption) } : {},
      },
      size: {
        default: 'medium',
        parseHTML: (element) => {
          const size = element.getAttribute('data-size')
          return isImageSize(size) ? size : 'medium'
        },
        renderHTML: (attributes) => ({ 'data-size': String(attributes.size) }),
      },
    }
  },

  // Only our own figures parse, so copying images inside the wiki keeps them. Another site's <img>
  // has no uploaded image behind it and is dropped; pasting the file itself uploads it.
  parseHTML() {
    return [
      {
        tag: 'figure[data-lf-image]',
        getAttrs: (element) => (isAssetId(element.getAttribute('data-asset-id')) ? null : false),
      },
    ]
  },

  renderHTML({ node, HTMLAttributes }) {
    const caption = typeof node.attrs.caption === 'string' ? node.attrs.caption : ''
    const image: DOMOutputSpec = [
      'img',
      {
        src: assetUrl(String(node.attrs.assetId), 'display'),
        alt: typeof node.attrs.alt === 'string' ? node.attrs.alt : '',
      },
    ]
    const figure = mergeAttributes(HTMLAttributes, { 'data-lf-image': '' })
    return caption ? ['figure', figure, image, ['figcaption', caption]] : ['figure', figure, image]
  },

  addNodeView() {
    return ReactNodeViewRenderer(ImageView)
  },

  addCommands() {
    return {
      insertImage:
        (attrs) =>
        ({ commands }) =>
          commands.insertContent({
            type: this.name,
            attrs: {
              assetId: attrs.assetId,
              alt: attrs.alt ?? null,
              caption: attrs.caption ?? null,
              size: attrs.size ?? 'medium',
            },
          }),
    }
  },

  addProseMirrorPlugins() {
    const editor = this.editor
    return [
      new Plugin({
        key: new PluginKey('imageFiles'),
        props: {
          handlePaste: (view, event) => {
            const data = event.clipboardData
            const files = Array.from(data?.files ?? [])
            // Word processors and spreadsheets put a picture of the copied text next to it: the
            // text wins.
            if (!files.length || data?.getData('text/plain')) return false
            void insertImageFiles(editor, files, view.state.selection.to)
            return true
          },
          handleDrop: (view, event, _slice, moved) => {
            const files = Array.from(event.dataTransfer?.files ?? [])
            if (moved || !files.length) return false
            void insertImageFiles(editor, files, dropPosition(view, event))
            return true
          },
        },
      }),
    ]
  },
})

// ---- uploading and inserting ------------------------------------------------------------------

/** The browser's file chooser, offering the image types the server takes. */
function pickImageFiles(): Promise<File[]> {
  return new Promise((resolve) => {
    const input = document.createElement('input')
    input.type = 'file'
    input.accept = IMAGE_TYPES.join(',')
    input.multiple = true
    input.addEventListener('change', () => resolve(Array.from(input.files ?? [])), { once: true })
    input.addEventListener('cancel', () => resolve([]), { once: true })
    input.click()
  })
}

function optionsOf(editor: Editor): ImageOptions {
  const extension = editor.extensionManager.extensions.find((candidate) => candidate.name === NAME)
  return (
    (extension?.options as ImageOptions | undefined) ?? {
      notify: () => undefined,
      uploaded: () => undefined,
      pickFiles: pickImageFiles,
    }
  )
}

/** Where dropped images go: the nearest place a block fits, next to the pointer. */
function dropPosition(view: EditorView, event: DragEvent): number {
  const at = view.posAtCoords({ left: event.clientX, top: event.clientY })
  if (!at) return view.state.selection.to
  const probe = view.state.schema.nodes[NAME]?.create()
  return (probe && dropPoint(view.state.doc, at.pos, new Slice(Fragment.from(probe), 0, 0))) ?? at.pos
}

/**
 * Follows a document position through every change, staying before text typed right there. A
 * place in a secret block is lost (`null`) once it isn't in that block any more: deleted, cut or
 * unwrapped meanwhile, the block can't take what was meant for it, and open text mustn't.
 */
function follow(editor: Editor, pos: number) {
  let current = pos
  const secret = secretAround(editor.state.doc, pos)
  const onTransaction = ({ transaction }: { transaction: Transaction }) => {
    current = transaction.mapping.map(current, -1)
  }
  editor.on('transaction', onTransaction)
  return {
    at: () => (secret === null || secretAround(editor.state.doc, current) === secret ? current : null),
    stop: () => void editor.off('transaction', onTransaction),
  }
}

/** The id of the secret block around `pos` (they only sit at the top level), `null` outside one. */
function secretAround(doc: ProseMirrorNode, pos: number): string | null {
  const $pos = doc.resolve(Math.min(pos, doc.content.size))
  const top = $pos.depth > 0 ? $pos.node(1) : null
  return top?.type.name === 'secretBlock' ? String(top.attrs.id) : null
}

/** Images still uploading, per editor. */
const uploading = new WeakMap<Editor, number>()

/** Where a freshly inserted image waits for its alt text, per editor. */
const describeNext = new WeakMap<Editor, number>()

/**
 * Uploads image files and inserts them, in order, where `at` points once they're stored. Other
 * files are left out with a notice; a refused upload is reported and the rest still go in.
 */
export async function insertImageFiles(editor: Editor, files: File[], at: number): Promise<void> {
  const place = follow(editor, at)
  try {
    await uploadAndInsert(editor, files, place.at)
  } finally {
    place.stop()
  }
}

/** Opens the file chooser and inserts the chosen images at `at`, by default the selection. */
export function chooseImages(editor: Editor, at = editor.state.selection.from): void {
  const place = follow(editor, at)
  void optionsOf(editor)
    .pickFiles()
    .then((files) => uploadAndInsert(editor, files, place.at))
    .finally(place.stop)
}

async function uploadAndInsert(editor: Editor, files: File[], at: () => number | null): Promise<void> {
  const options = optionsOf(editor)
  const images = files.filter(isImageFile)
  const leftOut = images.length < files.length
  if (leftOut) options.notify({ kind: 'notImage' })
  if (!images.length) return

  const count = (change: number) => {
    const running = (uploading.get(editor) ?? 0) + change
    uploading.set(editor, running)
    if (!editor.isDestroyed) options.notify({ kind: 'progress', uploading: running })
  }
  count(images.length)
  const results = await Promise.all(
    images.map((file) =>
      uploadAsset(file).then(
        (asset) => ({ file, asset }),
        (error: unknown) => ({ file, error }),
      ),
    ),
  )
  // They count as uploading until they're in the text, so whoever waits for them can save them.
  try {
    if (editor.isDestroyed) return
    const stored = results.flatMap((result) => ('asset' in result ? [result.asset] : []))
    stored.forEach((asset) => options.uploaded(asset))
    const place = at()
    if (stored.length && place === null) options.notify({ kind: 'placeLost', count: stored.length })
    else if (stored.length && place !== null) {
      insertImages(
        editor,
        place,
        stored.map((asset) => asset.id),
      )
      options.notify({ kind: 'inserted', count: stored.length })
      // Inserting clears the editor's notices: say again what was left out.
      if (leftOut) options.notify({ kind: 'notImage' })
    }
    const failure = results.find((result) => 'error' in result)
    if (failure && 'error' in failure)
      options.notify({ kind: 'failed', file: failure.file, error: failure.error })
  } finally {
    count(-images.length)
  }
}

/**
 * Inserts stored images where blocks may go at `at` (an empty paragraph gives way to them, text is
 * split), then selects the first so its alt text is asked for next. That only happens while the
 * author is still here: in the text, or nowhere else (not typing another image's alt text).
 */
function insertImages(editor: Editor, at: number, assetIds: string[]): void {
  const type = editor.schema.nodes[NAME]
  if (!type) return
  const nodes = assetIds.map((assetId) => type.create({ assetId }))
  const active = document.activeElement
  const describe = !active || active === document.body || active === editor.view.dom
  editor
    .chain()
    .insertContentAt(Math.min(at, editor.state.doc.content.size), Fragment.fromArray(nodes), {
      updateSelection: false,
    })
    .command(({ tr }) => {
      describeNext.delete(editor)
      if (!describe) return true
      // The insertion is the last step; the first image in its range is the first one inserted.
      let first: number | null = null
      tr.mapping.maps.at(-1)?.forEach((_oldStart, _oldEnd, start, end) => {
        tr.doc.nodesBetween(start, end, (node, pos) => {
          if (first === null && node.type === type) first = pos
          return first === null
        })
      })
      if (first !== null) {
        tr.setSelection(NodeSelection.create(tr.doc, first))
        describeNext.set(editor, first)
      }
      return true
    })
    .run()
}

// ---- the node view ----------------------------------------------------------------------------

/**
 * The image as it will read, plus its settings while it's selected in a focused editor. Focus
 * moving from the text into the settings keeps them open; ProseMirror selects an image that opens
 * the document, so selection alone would show them on load.
 */
function ImageView({ node, selected, editor, getPos, updateAttributes }: ReactNodeViewProps) {
  const { t } = useTranslation()
  const id = useId()
  const wrapper = useRef<HTMLElement>(null)
  const altInput = useRef<HTMLInputElement>(null)
  // The editor or these settings hold focus.
  const [active, setActive] = useState(() => editor.isFocused)
  const [focusWithin, setFocusWithin] = useState(false)
  const [brokenFor, setBrokenFor] = useState<string | null>(null)
  const assetId = String(node.attrs.assetId ?? '')
  const alt = typeof node.attrs.alt === 'string' ? node.attrs.alt : ''
  const caption = typeof node.attrs.caption === 'string' ? node.attrs.caption : ''
  const size: ImageSize = isImageSize(node.attrs.size) ? node.attrs.size : 'medium'
  // A freshly inserted image asks for its alt text straight away.
  const asked = selected && describeNext.get(editor) === getPos()
  const editing = editor.isEditable && (asked || focusWithin || (selected && active))

  useEffect(() => {
    const onFocus = () => setActive(true)
    const onBlur = ({ event }: EditorEvents['blur']) => {
      const to = event.relatedTarget
      setActive(to instanceof globalThis.Node && !!wrapper.current?.contains(to))
    }
    editor.on('focus', onFocus)
    editor.on('blur', onBlur)
    return () => {
      editor.off('focus', onFocus)
      editor.off('blur', onBlur)
    }
  }, [editor])

  useEffect(() => {
    if (!asked) return
    describeNext.delete(editor)
    altInput.current?.focus()
  }, [asked, editor])

  // Escape goes back to the image, still selected. Enter goes on with the text after it: typing
  // over the selected image would replace it.
  const backToText = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key !== 'Enter' && event.key !== 'Escape') return
    event.preventDefault()
    const pos = getPos()
    if (event.key === 'Escape' || typeof pos !== 'number') {
      editor.commands.focus()
      return
    }
    const after = pos + node.nodeSize
    editor
      .chain()
      .focus()
      .command(({ tr, state }) => {
        // Where no text follows, a new paragraph does.
        const paragraph = state.schema.nodes.paragraph
        if (!tr.doc.resolve(after).nodeAfter?.isTextblock) {
          if (!paragraph) return false
          tr.insert(after, paragraph.create())
        }
        tr.setSelection(TextSelection.create(tr.doc, after + 1))
        return true
      })
      .run()
  }

  const remove = () => {
    const pos = getPos()
    if (typeof pos !== 'number') return
    editor
      .chain()
      .focus()
      .deleteRange({ from: pos, to: pos + node.nodeSize })
      .run()
  }

  return (
    <NodeViewWrapper
      ref={wrapper}
      className="my-4 font-sans"
      onFocus={() => setFocusWithin(true)}
      onBlur={(event: FocusEvent<HTMLElement>) => {
        const to = event.relatedTarget
        if (event.currentTarget.contains(to)) return
        setFocusWithin(false)
        // Back to the text keeps the settings open (the image stays selected); anywhere else closes them.
        setActive(to === editor.view.dom)
      }}
    >
      <figure className={IMAGE_SIZE_CLASS[size]}>
        {brokenFor === assetId ? (
          <p
            data-drag-handle=""
            className={cn(
              'flex items-center gap-2 rounded-sm border border-dashed border-line-strong p-4 text-sm text-muted',
              editing && 'outline-2 outline-offset-2 outline-verdigris',
            )}
          >
            <ImageOff className="size-4 shrink-0" aria-hidden />
            {t('editor.image.unavailable')}
          </p>
        ) : (
          <img
            src={assetUrl(assetId, 'display')}
            alt={alt}
            draggable={false}
            data-drag-handle=""
            className={cn(
              'h-auto w-full rounded-sm',
              editing && 'outline-2 outline-offset-2 outline-verdigris',
            )}
            onError={() => setBrokenFor(assetId)}
          />
        )}
        {caption ? <figcaption className="mt-2 text-center text-sm text-muted">{caption}</figcaption> : null}
      </figure>
      {editing ? (
        <div
          role="group"
          aria-label={t('editor.image.settings')}
          className="mt-3 flex flex-col gap-3 rounded-sm border border-line bg-surface p-3 text-sm"
        >
          <div className="flex flex-col gap-1">
            <label htmlFor={`${id}-alt`} className="font-medium">
              {t('editor.image.alt')}
            </label>
            <LineInput
              ref={altInput}
              id={`${id}-alt`}
              value={alt}
              aria-describedby={`${id}-alt-hint`}
              onValue={(value) => updateAttributes({ alt: value })}
              onKeyDown={backToText}
            />
            <p id={`${id}-alt-hint`} className="text-xs text-muted">
              {t('editor.image.altHint')}
            </p>
          </div>
          <div className="flex flex-col gap-1">
            <label htmlFor={`${id}-caption`} className="font-medium">
              {t('editor.image.caption')}
            </label>
            <LineInput
              id={`${id}-caption`}
              value={caption}
              onValue={(value) => updateAttributes({ caption: value })}
              onKeyDown={backToText}
            />
          </div>
          <div className="flex flex-wrap items-end justify-between gap-3">
            <fieldset className="flex flex-col gap-1">
              <legend className="mb-1 font-medium">{t('editor.image.size')}</legend>
              <div className="flex flex-wrap gap-x-4 gap-y-2">
                {IMAGE_SIZES.map((option) => (
                  <label key={option} className="inline-flex items-center gap-2">
                    <input
                      type="radio"
                      name={`${id}-size`}
                      // 24px: inside the editor's text area they need the full touch-target size.
                      className="size-6 accent-[var(--verdigris)]"
                      checked={size === option}
                      onChange={() => updateAttributes({ size: option })}
                    />
                    {t(`editor.image.sizes.${option}`)}
                  </label>
                ))}
              </div>
            </fieldset>
            <Button variant="ghost" size="sm" onClick={remove}>
              <Trash2 aria-hidden />
              {t('editor.image.remove')}
            </Button>
          </div>
        </div>
      ) : null}
    </NodeViewWrapper>
  )
}

/**
 * Alt text or a caption: one line, blank reads as none. It shows its own copy of the text, so the
 * caret stays where the author types (the node view re-renders only after the event); a change
 * from elsewhere, such as an undo, replaces that copy.
 */
function LineInput({
  value,
  onValue,
  ...props
}: Omit<ComponentProps<'input'>, 'value' | 'onChange'> & {
  value: string
  onValue: (value: string | null) => void
}) {
  const [text, setText] = useState(value)
  const [shown, setShown] = useState(value)
  if (shown !== value) {
    setShown(value)
    setText(value)
  }
  return (
    <input
      {...props}
      className="h-9 rounded-sm border border-control-border bg-surface px-2"
      value={text}
      maxLength={MAX_IMAGE_TEXT}
      onChange={(event) => {
        const next = spaced(event.target.value)
        setText(next)
        onValue(next || null)
      }}
    />
  )
}
