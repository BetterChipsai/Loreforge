import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError } from '@/api/client'

import { ImagePicker } from './ImagePicker'

const api = vi.hoisted(() => ({
  library: [] as { id: string; filename: string }[],
  uploadAsset: vi.fn(),
  assetsChanged: vi.fn(),
}))
vi.mock('@/api/assets', async (original) => ({
  ...(await original<typeof import('@/api/assets')>()),
  assetLibraryQuery: (viewer: { key: string }) => ({
    queryKey: ['v', viewer.key, 'assets'],
    queryFn: () => Promise.resolve(api.library),
  }),
  uploadAsset: api.uploadAsset,
  assetsChanged: api.assetsChanged,
}))

function asset(id: string, filename: string) {
  return { id, filename, format: 'png', width: 640, height: 480, createdAt: '2026-10-01T00:00:00Z' }
}

function renderPicker(selectedId?: string) {
  const onSelect = vi.fn()
  const onClose = vi.fn()
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  render(
    <QueryClientProvider client={client}>
      <ImagePicker selectedId={selectedId} onSelect={onSelect} onClose={onClose} />
    </QueryClientProvider>,
  )
  return { onSelect, onClose }
}

describe('ImagePicker', () => {
  beforeEach(() => {
    api.library = [asset('a2', 'harbour.jpg'), asset('a1', 'harrow-portrait.png')]
    api.uploadAsset.mockReset()
    api.assetsChanged.mockReset()
    api.assetsChanged.mockResolvedValue(undefined)
  })

  it('lists the library as thumbnails named by their files, marking the current one', async () => {
    renderPicker('a1')
    const dialog = await screen.findByRole('dialog', { name: 'Choose an image' })
    const harbour = await within(dialog).findByRole('button', { name: 'harbour.jpg' })
    // The thumbnail is decorative: the file name labels the button.
    expect(harbour.querySelector('img')).toHaveAttribute('src', '/api/v1/assets/a2/thumb')
    expect(harbour.querySelector('img')).toHaveAttribute('alt', '')
    expect(harbour).not.toHaveAttribute('aria-current')
    expect(within(dialog).getByRole('button', { name: 'harrow-portrait.png' })).toHaveAttribute(
      'aria-current',
      'true',
    )
  })

  it('hands over the chosen image and closes', async () => {
    const user = userEvent.setup()
    const { onSelect, onClose } = renderPicker()
    await user.click(await screen.findByRole('button', { name: 'harbour.jpg' }))
    expect(onSelect).toHaveBeenCalledWith(expect.objectContaining({ id: 'a2', filename: 'harbour.jpg' }))
    expect(onClose).toHaveBeenCalled()
  })

  it('invites the first upload when the library is empty', async () => {
    api.library = []
    renderPicker()
    expect(await screen.findByText(/No images yet/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Upload image' })).toBeInTheDocument()
  })

  it('uploads a file, refreshes the library and chooses the new image', async () => {
    const user = userEvent.setup()
    const uploaded = asset('a3', 'map.webp')
    api.uploadAsset.mockResolvedValue(uploaded)
    const { onSelect, onClose } = renderPicker()
    const file = new File(['image bytes'], 'map.webp', { type: 'image/webp' })
    await user.upload(await screen.findByLabelText('Image file to upload'), file)

    await waitFor(() => expect(onSelect).toHaveBeenCalledWith(uploaded))
    expect(api.uploadAsset).toHaveBeenCalledWith(file)
    expect(api.assetsChanged).toHaveBeenCalled()
    expect(onClose).toHaveBeenCalled()
  })

  it('explains a refused upload in the reader’s language', async () => {
    const user = userEvent.setup()
    api.uploadAsset.mockRejectedValue(new ApiRequestError(422, 'image_too_large', 'too large', null))
    const { onSelect } = renderPicker()
    await user.upload(
      await screen.findByLabelText('Image file to upload'),
      new File(['image bytes'], 'huge.png', { type: 'image/png' }),
    )
    expect(await screen.findByRole('alert')).toHaveTextContent(/That image is too large/)
    expect(onSelect).not.toHaveBeenCalled()
  })

  it('says how to get a file past the server’s upload limit', async () => {
    const user = userEvent.setup()
    api.uploadAsset.mockRejectedValue(new ApiRequestError(413, 'upload_too_large', 'too large', null))
    renderPicker()
    expect(
      await screen.findByText(/Very large photos may need to be saved smaller first/),
    ).toBeInTheDocument()
    await user.upload(
      await screen.findByLabelText('Image file to upload'),
      new File(['image bytes'], 'camera.jpg', { type: 'image/jpeg' }),
    )
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'That file is larger than this server accepts. Save a smaller copy and upload that.',
    )
  })

  it('keeps the upload button focusable while the upload runs, and announces the upload', async () => {
    const user = userEvent.setup()
    let finish: (asset: unknown) => void = () => undefined
    api.uploadAsset.mockReturnValue(new Promise((resolve) => (finish = resolve)))
    renderPicker()
    const button = await screen.findByRole('button', { name: 'Upload image' })
    const input = screen.getByLabelText<HTMLInputElement>('Image file to upload')
    await user.click(button)
    await user.upload(input, new File(['image bytes'], 'map.webp', { type: 'image/webp' }))

    // Disabling it would drop focus out of the dialog; it only refuses a second upload.
    expect(button).toHaveAccessibleName('Uploading…')
    expect(button).toBeEnabled()
    expect(button).toHaveAttribute('aria-disabled', 'true')
    expect(screen.getByRole('status')).toHaveTextContent('Uploading…')
    const chooser = vi.spyOn(input, 'click')
    await user.click(button)
    expect(chooser).not.toHaveBeenCalled()
    finish(asset('a3', 'map.webp'))
    await waitFor(() => expect(screen.getByRole('status')).toBeEmptyDOMElement())
  })

  it('doesn’t choose an upload that finishes after the picker was closed', async () => {
    const user = userEvent.setup()
    let finish: (asset: unknown) => void = () => undefined
    api.uploadAsset.mockReturnValue(new Promise((resolve) => (finish = resolve)))
    const onSelect = vi.fn()
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
    client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
    function Field() {
      const [open, setOpen] = useState(true)
      return open ? <ImagePicker onSelect={onSelect} onClose={() => setOpen(false)} /> : <p>Closed</p>
    }
    render(
      <QueryClientProvider client={client}>
        <Field />
      </QueryClientProvider>,
    )
    await user.upload(
      await screen.findByLabelText('Image file to upload'),
      new File(['image bytes'], 'spoiler.png', { type: 'image/png' }),
    )
    await user.keyboard('{Escape}')
    expect(await screen.findByText('Closed')).toBeInTheDocument()

    finish(asset('a3', 'spoiler.png'))
    // The library still learns of it; the page doesn't get it.
    await waitFor(() => expect(api.assetsChanged).toHaveBeenCalled())
    await new Promise((settle) => setTimeout(settle, 0))
    expect(onSelect).not.toHaveBeenCalled()
  })

  it('refuses a file the browser names as something other than an image, without sending it', async () => {
    // Accept filtering is the browser's; this file gets past it, as a drop or "all files" would.
    const user = userEvent.setup({ applyAccept: false })
    renderPicker()
    await user.upload(
      await screen.findByLabelText('Image file to upload'),
      new File(['<svg/>'], 'crest.svg', { type: 'image/svg+xml' }),
    )
    expect(await screen.findByRole('alert')).toHaveTextContent(/Upload a PNG, JPEG, WebP or GIF image/)
    expect(api.uploadAsset).not.toHaveBeenCalled()
  })
})
