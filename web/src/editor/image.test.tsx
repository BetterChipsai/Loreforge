import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { Editor, type JSONContent } from '@tiptap/core'
import { Slice } from '@tiptap/pm/model'
import { NodeSelection, TextSelection } from '@tiptap/pm/state'
import type { ReactNode } from 'react'
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'

import type { AssetView } from '@/api/assets'
import { ApiRequestError } from '@/api/client'

import { buildExtensions } from './extensions'
import { RichTextEditor } from './RichTextEditor'
import { slashItems } from './suggestions'
import { UploadingContext } from './uploading'

const uploadAsset = vi.hoisted(() => vi.fn<(file: File) => Promise<AssetView>>())
vi.mock('@/api/assets', async (original) => ({
  ...(await original<typeof import('@/api/assets')>()),
  uploadAsset,
}))

const TOWER = '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0c'
const MAP = '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0d'
const FACE = '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0f'

const env = {
  players: [],
  names: new Map<string, string>(),
  pageEffective: undefined,
  mentionStatus: new Map(),
}

function asset(id: string): AssetView {
  return { id, filename: 'x.png', format: 'png', width: 800, height: 600, createdAt: '2026-10-02T00:00:00Z' }
}

function png(name: string): File {
  return new File(['png'], name, { type: 'image/png' })
}

function paragraph(text: string): JSONContent {
  return { type: 'paragraph', content: [{ type: 'text', text }] }
}

function image(attrs: Record<string, unknown> = {}): JSONContent {
  return { type: 'image', attrs: { assetId: TOWER, alt: null, caption: null, size: 'medium', ...attrs } }
}

/** A promise the test settles by hand, to look at the editor while an upload runs. */
function deferred<T>() {
  let resolve: (value: T) => void = () => undefined
  const promise = new Promise<T>((settle) => {
    resolve = settle
  })
  return { promise, resolve }
}

/** What a paste of files puts on the clipboard, with any text copied along. */
function clipboard(files: File[], text = ''): ClipboardEvent {
  return {
    clipboardData: { files, getData: (type: string) => (type === 'text/plain' ? text : '') },
  } as unknown as ClipboardEvent
}

let editors: Editor[] = []
afterEach(() => {
  editors.forEach((instance) => instance.destroy())
  editors = []
})

function bare(content: JSONContent[] | string, options: Parameters<typeof buildExtensions>[0] = {}): Editor {
  const instance = new Editor({
    extensions: buildExtensions(options),
    content: typeof content === 'string' ? content : { type: 'doc', content },
  })
  editors.push(instance)
  return instance
}

/** The editor's blocks, without the empty paragraph TipTap keeps at the end. */
function blocks(instance: Editor): JSONContent[] {
  const content = [...(instance.getJSON().content ?? [])]
  while (content.at(-1)?.type === 'paragraph' && !content.at(-1)?.content) content.pop()
  return content
}

function renderEditor(content: JSONContent[], wrap: (children: ReactNode) => ReactNode = (c) => c) {
  const onChange = vi.fn<(doc: JSONContent) => void>()
  render(
    wrap(
      <>
        <span id="body-label">Text</span>
        <RichTextEditor
          content={{ type: 'doc', content }}
          onChange={onChange}
          labelledBy="body-label"
          env={env}
          onQuickCreate={() => Promise.reject(new Error('not in this test'))}
        />
      </>,
    ),
  )
  const surface = screen.getByRole('textbox', { name: 'Text' })
  // TipTap hangs the editor on its element.
  const editor: unknown = Reflect.get(surface, 'editor')
  if (!(editor instanceof Editor)) throw new Error('the editor is not mounted')
  return { editor, surface, onChange }
}

beforeAll(() => {
  // jsdom has no layout, and ProseMirror measures text to scroll the selection into view.
  Range.prototype.getClientRects = () => [] as unknown as DOMRectList
  Range.prototype.getBoundingClientRect = () => DOMRect.fromRect()
})

beforeEach(() => uploadAsset.mockReset())

describe('the image node', () => {
  it('inserts with exactly the four attributes the server takes', () => {
    const editor = bare([paragraph('Before')])
    editor.commands.insertImage({ assetId: TOWER })
    const inserted = editor.getJSON().content?.find((node) => node.type === 'image')
    expect(inserted).toEqual(image())
    expect(Object.keys(inserted?.attrs ?? {})).toEqual(['assetId', 'alt', 'caption', 'size'])
  })

  it('round-trips through JSON', () => {
    const doc = [
      image({ alt: 'The old tower', caption: 'Seen from the bay', size: 'full' }),
      paragraph('After'),
    ]
    expect(bare(doc).getJSON().content).toEqual(doc)
  })

  it('round-trips through its own HTML, so copy and paste inside the wiki keep it', () => {
    const doc = [
      image({ alt: 'The old tower', caption: 'Seen from the bay', size: 'small' }),
      paragraph('After'),
    ]
    const html = bare(doc).getHTML()
    expect(html).toContain(`<img src="/api/v1/assets/${TOWER}/display" alt="The old tower">`)
    expect(html).not.toContain('style=')
    expect(bare(html).getJSON().content).toEqual(doc)
  })

  it('drops images pasted from other sites and figures that only look like ours', () => {
    const editor = bare([paragraph('')])
    editor.view.pasteHTML(
      '<p>Look <img src="https://example.com/tower.png" alt="A tower"></p>' +
        '<figure data-lf-image data-asset-id="not-an-id"><img src="https://example.com/x.png"></figure>',
      new Event('paste') as ClipboardEvent,
    )
    expect(JSON.stringify(editor.getJSON())).not.toContain('"image"')
    expect(editor.getText()).toContain('Look')
  })

  it('keeps pasted alt text and captions to one line', () => {
    const editor = bare(
      `<figure data-lf-image data-asset-id="${TOWER}" data-alt="Two&#10;lines" data-size="huge"></figure>`,
    )
    expect(editor.getJSON().content?.[0]).toEqual(image({ alt: 'Two lines' }))
  })
})

/**
 * Focuses the editor with the image at `pos` selected, and returns its settings. jsdom's selection
 * emulation turns the selection into a gap cursor once the editor gains focus, and again on a
 * simulated click, so the tests select after focus settles and focus the inputs directly.
 */
async function selectImage(editor: Editor, surface: HTMLElement, pos: number): Promise<HTMLElement> {
  act(() => surface.focus())
  await act(() => new Promise((settle) => setTimeout(settle, 50)))
  act(() => void editor.commands.setNodeSelection(pos))
  return screen.findByRole('group', { name: 'Image settings' })
}

describe('the image controls', () => {
  it('appear when the image is selected and edit its alt text, caption and size', async () => {
    const user = userEvent.setup()
    const { editor, surface, onChange } = renderEditor([image(), paragraph('After')])
    // An image opening the document starts out selected, but the settings wait for focus.
    expect(editor.state.selection).toBeInstanceOf(NodeSelection)
    expect(screen.queryByRole('group', { name: 'Image settings' })).toBeNull()

    const settings = await selectImage(editor, surface, 0)
    const alt = within(settings).getByRole('textbox', { name: 'Alt text' })
    expect(alt).toHaveAccessibleDescription(
      'Describe the image for players who can’t see it. Leave it empty if it’s only decoration.',
    )
    act(() => alt.focus())
    await user.keyboard('The old tower')
    act(() => within(settings).getByRole('textbox', { name: 'Caption' }).focus())
    await user.keyboard('Seen from the bay')
    await user.click(within(settings).getByRole('radio', { name: 'Full width' }))

    const expected = image({ alt: 'The old tower', caption: 'Seen from the bay', size: 'full' })
    expect(editor.getJSON().content?.[0]).toEqual(expected)
    expect(onChange.mock.lastCall?.[0].content?.[0]).toEqual(expected)
    expect(screen.getByRole('img', { name: 'The old tower' })).toBeInTheDocument()
    expect(screen.getByText('Seen from the bay', { selector: 'figcaption' })).toBeInTheDocument()
  })

  it('clear back to none and remove the image', async () => {
    const user = userEvent.setup()
    const { editor, surface } = renderEditor([paragraph('Before'), image({ alt: 'x' }), paragraph('After')])
    const settings = await selectImage(editor, surface, 8)
    act(() => within(settings).getByRole('textbox', { name: 'Alt text' }).focus())
    await user.keyboard('{Backspace}')
    expect(editor.getJSON().content?.[1]).toEqual(image())

    await user.click(within(settings).getByRole('button', { name: 'Remove image' }))
    expect(blocks(editor)).toEqual([paragraph('Before'), paragraph('After')])
  })

  it('close when focus leaves the editor', async () => {
    const user = userEvent.setup()
    const { editor, surface } = renderEditor([image(), paragraph('After')])
    render(<button type="button">Elsewhere</button>)
    const settings = await selectImage(editor, surface, 0)
    act(() => within(settings).getByRole('textbox', { name: 'Caption' }).focus())
    await user.click(screen.getByRole('button', { name: 'Elsewhere' }))
    expect(screen.queryByRole('group', { name: 'Image settings' })).toBeNull()
  })

  it('go back to the text on Escape', async () => {
    const user = userEvent.setup()
    const { editor, surface } = renderEditor([image(), paragraph('After')])
    const settings = await selectImage(editor, surface, 0)
    act(() => within(settings).getByRole('textbox', { name: 'Alt text' }).focus())
    await user.keyboard('{Escape}')
    await waitFor(() => expect(surface).toHaveFocus())
  })

  it('go on with the text after the image on Enter, so typing doesn’t replace the image', async () => {
    const user = userEvent.setup()
    const { editor, surface } = renderEditor([image(), paragraph('After')])
    const settings = await selectImage(editor, surface, 0)
    act(() => within(settings).getByRole('textbox', { name: 'Alt text' }).focus())
    await user.keyboard('The old tower{Enter}')
    await waitFor(() => expect(surface).toHaveFocus())
    // A text cursor at the start of the paragraph after the image.
    expect(editor.state.selection).toBeInstanceOf(TextSelection)
    expect(editor.state.selection.from).toBe(2)
    await user.keyboard('T')
    expect(editor.getJSON().content?.[0]).toEqual(image({ alt: 'The old tower' }))
  })

  it('open a paragraph after the image on Enter when no text follows it', async () => {
    const user = userEvent.setup()
    const { editor, surface } = renderEditor([image(), image({ assetId: MAP })])
    const settings = await selectImage(editor, surface, 0)
    act(() => within(settings).getByRole('textbox', { name: 'Alt text' }).focus())
    await user.keyboard('{Enter}')
    expect(editor.getJSON().content?.slice(0, 3)).toEqual([
      image(),
      { type: 'paragraph' },
      image({ assetId: MAP }),
    ])
    expect(editor.state.selection).toBeInstanceOf(TextSelection)
    expect(editor.state.selection.from).toBe(2)
  })

  it('keep the caret where the author edits the alt text and the caption', async () => {
    const user = userEvent.setup()
    const { editor, surface } = renderEditor([
      image({ alt: 'The old tower by the bay', caption: 'Seen at dusk' }),
      paragraph('After'),
    ])
    const settings = await selectImage(editor, surface, 0)
    const alt = within(settings).getByRole<HTMLInputElement>('textbox', { name: 'Alt text' })
    act(() => alt.focus())
    // Right after "tower".
    alt.setSelectionRange(13, 13)
    await user.keyboard('s, old')
    expect(alt).toHaveValue('The old towers, old by the bay')
    expect(alt.selectionStart).toBe(19)

    const caption = within(settings).getByRole<HTMLInputElement>('textbox', { name: 'Caption' })
    act(() => caption.focus())
    caption.setSelectionRange(0, 0)
    await user.keyboard('Not ')
    expect(caption).toHaveValue('Not Seen at dusk')
    expect(caption.selectionStart).toBe(4)
    expect(editor.getJSON().content?.[0]).toEqual(
      image({ alt: 'The old towers, old by the bay', caption: 'Not Seen at dusk' }),
    )
  })

  it('follow an undone change to the alt text', async () => {
    const user = userEvent.setup()
    const { editor, surface } = renderEditor([image({ alt: 'The old tower' }), paragraph('After')])
    const settings = await selectImage(editor, surface, 0)
    const alt = within(settings).getByRole('textbox', { name: 'Alt text' })
    act(() => alt.focus())
    await user.keyboard('s')
    expect(alt).toHaveValue('The old towers')
    act(() => void editor.commands.undo())
    await waitFor(() => expect(alt).toHaveValue('The old tower'))
  })

  it('turn a pasted tab or line break into a space, as the server keeps them to one line', async () => {
    const user = userEvent.setup()
    const { editor, surface } = renderEditor([image(), paragraph('After')])
    const settings = await selectImage(editor, surface, 0)
    act(() => within(settings).getByRole('textbox', { name: 'Alt text' }).focus())
    await user.paste('Harbour\tat dusk')
    act(() => within(settings).getByRole('textbox', { name: 'Caption' }).focus())
    await user.paste('Seen\t\tfrom the bay')
    expect(editor.getJSON().content?.[0]).toEqual(
      image({ alt: 'Harbour at dusk', caption: 'Seen from the bay' }),
    )
  })

  it('show a placeholder when the file can’t be loaded', async () => {
    renderEditor([image({ alt: 'The old tower' })])
    fireEvent.error(await screen.findByRole('img', { name: 'The old tower' }))
    expect(screen.getByText('This image couldn’t be loaded.')).toBeInTheDocument()
    expect(screen.queryByRole('img')).toBeNull()
  })
})

describe('image uploads', () => {
  it('upload a pasted image, insert it at the cursor and ask for its alt text', async () => {
    const upload = deferred<AssetView>()
    uploadAsset.mockReturnValueOnce(upload.promise)
    const { editor } = renderEditor([paragraph('Before'), paragraph('After')])
    act(() => void editor.commands.setTextSelection(7))

    let handled = false
    act(() => {
      handled = editor.view.pasteHTML('', clipboard([png('tower.png')]))
    })
    expect(handled).toBe(true)
    expect(uploadAsset).toHaveBeenCalledWith(expect.objectContaining({ name: 'tower.png' }))
    expect(screen.getByText('Uploading the image…')).toHaveRole('status')

    await act(async () => {
      upload.resolve(asset(TOWER))
      await upload.promise
    })
    expect(blocks(editor)).toEqual([paragraph('Before'), image(), paragraph('After')])
    await waitFor(() => expect(screen.getByRole('textbox', { name: 'Alt text' })).toHaveFocus())
    expect(screen.getByText('Added the image. Describe it in its alt text.')).toHaveRole('status')
  })

  it('leave out files that aren’t images, and say so', async () => {
    const { editor } = renderEditor([paragraph('Before')])
    const pdf = new File(['%PDF'], 'notes.pdf', { type: 'application/pdf' })
    act(() => void editor.view.pasteHTML('', clipboard([pdf])))
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'Only images can go into the text. Choose PNG, JPEG, WebP or GIF files.',
    )
    expect(uploadAsset).not.toHaveBeenCalled()
    expect(blocks(editor)).toEqual([paragraph('Before')])
  })

  it('keep saying which files were left out once the images are in', async () => {
    uploadAsset.mockResolvedValueOnce(asset(MAP))
    const { editor } = renderEditor([paragraph('Before')])
    act(() => void editor.commands.setTextSelection(7))
    const pdf = new File(['%PDF'], 'notes.pdf', { type: 'application/pdf' })
    act(() => void editor.view.pasteHTML('', clipboard([png('map.png'), pdf])))
    await waitFor(() => expect(blocks(editor)).toEqual([paragraph('Before'), image({ assetId: MAP })]))
    expect(screen.getByRole('alert')).toHaveTextContent(
      'Only images can go into the text. Choose PNG, JPEG, WebP or GIF files.',
    )
  })

  it('leave out an image whose secret block went away while it uploaded, and say so', async () => {
    const upload = deferred<AssetView>()
    uploadAsset.mockReturnValueOnce(upload.promise)
    const secret = {
      type: 'secretBlock',
      attrs: { id: '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0e', audience: { kind: 'dm' }, label: null },
      content: [paragraph('Hidden')],
    }
    const { editor } = renderEditor([paragraph('Open'), secret])
    // At the end of "Hidden", inside the secret block.
    act(() => void editor.commands.setTextSelection(14))
    act(() => void editor.view.pasteHTML('', clipboard([png('face.png')])))
    // The DM deletes the whole block meanwhile.
    act(() => void editor.commands.deleteRange({ from: 6, to: 16 }))

    await act(async () => {
      upload.resolve(asset(FACE))
      await upload.promise
    })
    expect(blocks(editor)).toEqual([paragraph('Open')])
    expect(screen.getByRole('alert')).toHaveTextContent(
      'The image wasn’t added: the secret block it was going into is gone. Add it again where it belongs.',
    )
  })

  it('still insert an image whose secret block changed around it while it uploaded', async () => {
    const upload = deferred<AssetView>()
    uploadAsset.mockReturnValueOnce(upload.promise)
    const id = '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0e'
    const { editor } = renderEditor([
      paragraph('Open'),
      {
        type: 'secretBlock',
        attrs: { id, audience: { kind: 'dm' }, label: null },
        content: [paragraph('Hidden')],
      },
    ])
    act(() => void editor.commands.setTextSelection(14))
    act(() => void editor.view.pasteHTML('', clipboard([png('face.png')])))
    act(() => void editor.commands.insertContentAt(8, 'Still '))

    await act(async () => {
      upload.resolve(asset(FACE))
      await upload.promise
    })
    expect(blocks(editor)[1]).toEqual({
      type: 'secretBlock',
      attrs: { id, audience: { kind: 'dm' }, label: null },
      content: [paragraph('Still Hidden'), image({ assetId: FACE })],
    })
  })

  it('leave the alt text being typed alone when another image arrives', async () => {
    const user = userEvent.setup()
    const second = deferred<AssetView>()
    uploadAsset.mockResolvedValueOnce(asset(TOWER)).mockReturnValueOnce(second.promise)
    const { editor } = renderEditor([paragraph('Before')])
    act(() => void editor.commands.setTextSelection(7))
    act(() => void editor.view.pasteHTML('', clipboard([png('tower.png')])))
    const alt = await screen.findByRole('textbox', { name: 'Alt text' })
    await waitFor(() => expect(alt).toHaveFocus())
    // A second, separate paste, after the first image.
    act(() => void editor.view.pasteHTML('', clipboard([png('map.png')])))
    await user.keyboard('The harbour')

    await act(async () => {
      second.resolve(asset(MAP))
      await second.promise
    })
    await user.keyboard(' at dusk')
    expect(alt).toHaveFocus()
    expect(blocks(editor)).toEqual([
      paragraph('Before'),
      image({ alt: 'The harbour at dusk' }),
      image({ assetId: MAP }),
    ])
  })

  it('report its uploads to the page until the images are in the text', async () => {
    const upload = deferred<AssetView>()
    uploadAsset.mockReturnValueOnce(upload.promise)
    let editorRef: Editor | null = null
    const inTextWhenDone: JSONContent[][] = []
    const countUploads = vi.fn((change: number) => {
      if (change < 0 && editorRef) inTextWhenDone.push(blocks(editorRef))
    })
    const { editor } = renderEditor([paragraph('Before')], (children) => (
      <UploadingContext.Provider value={countUploads}>{children}</UploadingContext.Provider>
    ))
    editorRef = editor
    act(() => void editor.commands.setTextSelection(7))
    act(() => void editor.view.pasteHTML('', clipboard([png('tower.png')])))
    expect(countUploads.mock.calls).toEqual([[1]])

    await act(async () => {
      upload.resolve(asset(TOWER))
      await upload.promise
    })
    expect(countUploads.mock.calls).toEqual([[1], [-1]])
    // Done only once the image is in, so the page saves it right after.
    expect(inTextWhenDone).toEqual([[paragraph('Before'), image()]])
  })

  it('stop counting the uploads of an editor that goes away', () => {
    uploadAsset.mockReturnValueOnce(new Promise(() => undefined))
    const countUploads = vi.fn<(change: number) => void>()
    const { editor } = renderEditor([paragraph('Before')], (children) => (
      <UploadingContext.Provider value={countUploads}>{children}</UploadingContext.Provider>
    ))
    act(() => void editor.view.pasteHTML('', clipboard([png('tower.png')])))
    cleanup()
    expect(countUploads.mock.calls).toEqual([[1], [-1]])
  })

  it('report a refused upload and still insert the others', async () => {
    uploadAsset
      .mockRejectedValueOnce(new ApiRequestError(415, 'unsupported_image', 'Unsupported'))
      .mockResolvedValueOnce(asset(MAP))
    const { editor } = renderEditor([paragraph('Before')])
    act(() => void editor.commands.setTextSelection(7))
    act(() => void editor.view.pasteHTML('', clipboard([png('broken.png'), png('map.png')])))
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'Couldn’t upload “broken.png”. Upload a PNG, JPEG, WebP or GIF image that isn’t damaged.',
    )
    expect(blocks(editor)).toEqual([paragraph('Before'), image({ assetId: MAP })])
  })

  it('let copied text win over the picture of it that comes along', () => {
    const editor = bare([paragraph('Before')])
    expect(editor.view.pasteHTML('', clipboard([png('cells.png')], 'A1 B1'))).toBe(false)
    expect(uploadAsset).not.toHaveBeenCalled()
  })

  it('insert dropped images where a block fits next to the pointer', async () => {
    uploadAsset.mockResolvedValueOnce(asset(TOWER))
    const editor = bare([paragraph('One'), paragraph('Two')])
    // Early in "Two": the image goes before that paragraph.
    vi.spyOn(editor.view, 'posAtCoords').mockReturnValue({ pos: 6, inside: -1 })
    const drop = {
      dataTransfer: { files: [png('tower.png')] },
      clientX: 10,
      clientY: 10,
    } as unknown as DragEvent
    const handled = editor.view.someProp('handleDrop', (handle) =>
      handle(editor.view, drop, Slice.empty, false),
    )
    expect(handled).toBe(true)
    await vi.waitFor(() => expect(blocks(editor)).toEqual([paragraph('One'), image(), paragraph('Two')]))
    // Moving content inside the editor is ProseMirror's job.
    expect(
      editor.view.someProp('handleDrop', (handle) => handle(editor.view, drop, Slice.empty, true)),
    ).toBeFalsy()
  })

  it('/image chooses files and inserts them where the command was typed', async () => {
    uploadAsset.mockResolvedValueOnce(asset(TOWER)).mockResolvedValueOnce(asset(MAP))
    const editor = bare([paragraph('See /image')], {
      image: { pickFiles: () => Promise.resolve([png('tower.png'), png('map.png')]) },
    })
    const [command] = slashItems('image', (key) => key)
    expect(command?.key).toBe('image')
    // The cursor sits after the typed command, as when it's picked from the menu.
    editor.commands.setTextSelection(11)
    command?.run(editor, { from: 5, to: 11 })
    await vi.waitFor(() =>
      expect(blocks(editor)).toEqual([paragraph('See '), image(), image({ assetId: MAP })]),
    )
  })

  it('refresh the DM’s image library after an upload', async () => {
    uploadAsset.mockResolvedValueOnce(asset(TOWER))
    const client = new QueryClient()
    client.setQueryData(['me'], { id: 'dm', role: 'dm' })
    const invalidate = vi.spyOn(client, 'invalidateQueries')
    const { editor } = renderEditor([paragraph('Before')], (children) => (
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    ))
    act(() => void editor.view.pasteHTML('', clipboard([png('tower.png')])))
    await waitFor(() => expect(invalidate).toHaveBeenCalledWith({ queryKey: ['v', 'dm', 'assets'] }))
  })
})
