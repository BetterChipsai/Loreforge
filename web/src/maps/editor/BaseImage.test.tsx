import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError } from '@/api/client'
import { mapKeys, type MapView, type PendingImage } from '@/api/maps'
import type { ViewerScope } from '@/api/viewer'

import { BaseImage } from './BaseImage'
import { dmScope, testMap } from './testing'

const uploadMapImage = vi.hoisted(() => vi.fn())
vi.mock('@/api/maps', async (original) => ({
  ...(await original<typeof import('@/api/maps')>()),
  uploadMapImage,
}))

const processing: PendingImage = { id: 'new', status: 'processing', progress: 40, width: 4000, height: 2000 }

function withPending(map: MapView, pendingImage: PendingImage): MapView {
  return { ...map, dm: { ...map.dm!, pendingImage } }
}

function renderImage(map: MapView) {
  const announce = vi.fn()
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(mapKeys.map(dmScope, map.id), map)
  render(
    <QueryClientProvider client={client}>
      <BaseImage map={map} scope={dmScope} announce={announce} />
    </QueryClientProvider>,
  )
  return { announce, client }
}

const png = () => new File(['png'], 'vale.png', { type: 'image/png' })

describe('BaseImage', () => {
  beforeEach(() => {
    uploadMapImage.mockReset()
    uploadMapImage.mockResolvedValue(processing)
  })

  it('invites the first upload while the map has no image', async () => {
    const user = userEvent.setup()
    const { announce, client } = renderImage(testMap({ image: null }))
    expect(screen.getByRole('heading', { name: 'This map has no image yet' })).toBeInTheDocument()
    const button = screen.getByRole('button', { name: 'Upload map image' })
    expect(button).toHaveAccessibleDescription(/PNG, JPEG, WebP or GIF/)

    await user.upload(screen.getByLabelText('Map image file'), png())
    expect(uploadMapImage).toHaveBeenCalledWith('map', expect.any(File))
    // The progress shows at once, from the upload's answer.
    await waitFor(() =>
      expect(client.getQueryData<MapView>(mapKeys.map(dmScope, 'map'))?.dm?.pendingImage).toEqual(processing),
    )
    expect(announce).toHaveBeenCalledWith({ kind: 'saved', message: 'Uploaded. Preparing the new image…' })
  })

  it('replaces an image, saying the map keeps the old one until the new one is ready', async () => {
    const user = userEvent.setup()
    renderImage(testMap())
    const button = screen.getByRole('button', { name: 'Replace image' })
    expect(button).toHaveAccessibleDescription(
      'The map keeps its current image until the new one is ready. Pins and areas keep their relative positions.',
    )
    await user.upload(screen.getByLabelText('Map image file'), png())
    expect(uploadMapImage).toHaveBeenCalled()
  })

  it('shows the progress of an image being prepared', () => {
    renderImage(withPending(testMap(), processing))
    const bar = screen.getByRole('progressbar', { name: 'Preparing the new image: 40 %' })
    expect(bar).toHaveAttribute('value', '40')
    expect(bar).toHaveAttribute('max', '100')
    expect(screen.getByRole('button', { name: 'Replace image' })).toHaveAttribute('aria-disabled', 'true')
  })

  it('says why a new image failed, by its error code', () => {
    renderImage(
      withPending(testMap(), { ...processing, status: 'failed', progress: null, error: 'unsupported_image' }),
    )
    expect(screen.getByRole('alert')).toHaveTextContent(
      'The new image couldn’t be used. Upload a PNG, JPEG, WebP or GIF image that isn’t damaged. Upload another one.',
    )
  })

  it('refuses a file that isn’t an image before uploading it', async () => {
    const user = userEvent.setup({ applyAccept: false })
    renderImage(testMap())
    await user.upload(
      screen.getByLabelText('Map image file'),
      new File(['x'], 'notes.txt', { type: 'text/plain' }),
    )
    expect(uploadMapImage).not.toHaveBeenCalled()
    expect(screen.getByRole('alert')).toHaveTextContent('Upload a PNG, JPEG, WebP or GIF image')
  })

  it('files the upload’s answer under the DM’s map, even after a switch to view as player', async () => {
    const user = userEvent.setup()
    let answer: (pending: PendingImage) => void = () => {}
    const uploading = new Promise<PendingImage>((resolve) => (answer = resolve))
    uploadMapImage.mockReturnValue(uploading)
    const map = testMap()
    const asScope: ViewerScope = {
      key: 'as:mira',
      headers: { 'X-View-As': 'mira' },
      isDm: false,
      viewingAs: 'mira',
    }
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
    client.setQueryData(mapKeys.map(dmScope, map.id), map)
    const ui = (scope: ViewerScope) => (
      <QueryClientProvider client={client}>
        <BaseImage map={map} scope={scope} announce={vi.fn()} />
      </QueryClientProvider>
    )
    const { rerender } = render(ui(dmScope))
    await user.upload(screen.getByLabelText('Map image file'), png())
    expect(uploadMapImage).toHaveBeenCalledTimes(1)

    rerender(ui(asScope))
    await act(async () => {
      answer(processing)
      await uploading
    })
    await waitFor(() =>
      expect(client.getQueryData<MapView>(mapKeys.map(dmScope, map.id))?.dm?.pendingImage).toEqual(
        processing,
      ),
    )
  })

  it('shows a refused upload', async () => {
    const user = userEvent.setup()
    uploadMapImage.mockRejectedValue(new ApiRequestError(413, 'upload_too_large', 'big'))
    renderImage(testMap())
    await user.upload(screen.getByLabelText('Map image file'), png())
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'That file is larger than this server accepts.',
    )
  })
})
