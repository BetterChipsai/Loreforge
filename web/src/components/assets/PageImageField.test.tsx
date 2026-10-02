import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { PageKind } from '@/kinds/meta'

import { type PageImageDraft, PageImageField } from './PageImageField'

const api = vi.hoisted(() => ({ uploadAsset: vi.fn(), assetsChanged: vi.fn() }))
vi.mock('@/api/assets', async (original) => ({
  ...(await original<typeof import('@/api/assets')>()),
  assetLibraryQuery: (viewer: { key: string }) => ({
    queryKey: ['v', viewer.key, 'assets'],
    queryFn: () =>
      Promise.resolve([
        { id: 'a2', filename: 'harbour.jpg', format: 'jpeg', width: 1, height: 1, createdAt: '' },
        { id: 'a1', filename: 'harrow.png', format: 'png', width: 1, height: 1, createdAt: '' },
      ]),
  }),
  uploadAsset: api.uploadAsset,
  assetsChanged: api.assetsChanged,
}))

/** The field as the editor holds it; every change it reports is recorded. */
function renderField(kind: PageKind, initial: PageImageDraft | null) {
  const changes: (PageImageDraft | null)[] = []
  function Harness() {
    const [value, setValue] = useState(initial)
    return (
      <PageImageField
        kind={kind}
        title="Harrow"
        value={value}
        onChange={(next) => {
          changes.push(next)
          setValue(next)
        }}
      />
    )
  }
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  render(
    <QueryClientProvider client={client}>
      <Harness />
    </QueryClientProvider>,
  )
  return changes
}

describe('PageImageField', () => {
  beforeEach(() => {
    api.uploadAsset.mockReset()
  })

  it('calls a character’s image a portrait and says everyone who sees the page sees it', () => {
    renderField('character', null)
    const field = screen.getByRole('group', { name: 'Portrait' })
    expect(field).toHaveAccessibleDescription(/Everyone who can see this page sees its image/)
    expect(within(field).getByText('No image yet.')).toBeInTheDocument()
    expect(within(field).queryByRole('textbox')).not.toBeInTheDocument()
  })

  it('calls other kinds’ image a cover', () => {
    renderField('site', null)
    expect(screen.getByRole('group', { name: 'Cover image' })).toBeInTheDocument()
  })

  it('chooses an image from the library and returns focus to the field', async () => {
    const user = userEvent.setup()
    const changes = renderField('character', null)
    const choose = screen.getByRole('button', { name: 'Choose image' })
    await user.click(choose)
    await user.click(await screen.findByRole('button', { name: 'harrow.png' }))

    expect(changes).toEqual([{ assetId: 'a1', alt: '' }])
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
    // Without a description, the preview reads the page title, as players' views do.
    expect(screen.getByRole('img', { name: 'Harrow' })).toHaveAttribute('src', '/api/v1/assets/a1/thumb')
    expect(screen.getByRole('button', { name: 'Change image' })).toHaveFocus()
  })

  it('keeps the description when the same image is chosen again, and drops it for another', async () => {
    const user = userEvent.setup()
    const changes = renderField('character', { assetId: 'a1', alt: 'A grey-eyed man' })
    await user.click(screen.getByRole('button', { name: 'Change image' }))
    await user.click(await screen.findByRole('button', { name: 'harrow.png' }))
    await user.click(screen.getByRole('button', { name: 'Change image' }))
    await user.click(await screen.findByRole('button', { name: 'harbour.jpg' }))
    expect(changes).toEqual([
      { assetId: 'a1', alt: 'A grey-eyed man' },
      { assetId: 'a2', alt: '' },
    ])
  })

  it('edits the description of the image', async () => {
    const user = userEvent.setup()
    const changes = renderField('character', { assetId: 'a1', alt: '' })
    const alt = screen.getByRole('textbox', { name: 'Describe the image' })
    expect(alt).toHaveAccessibleDescription(/the page title read instead/)
    expect(alt).toHaveAttribute('maxlength', '500')
    await user.type(alt, 'Scarred')
    expect(changes.at(-1)).toEqual({ assetId: 'a1', alt: 'Scarred' })
    expect(screen.getByRole('img', { name: 'Scarred' })).toBeInTheDocument()
  })

  it('removes the image', async () => {
    const user = userEvent.setup()
    const changes = renderField('character', { assetId: 'a1', alt: 'A grey-eyed man' })
    await user.click(screen.getByRole('button', { name: 'Remove image' }))
    expect(changes).toEqual([null])
    expect(screen.queryByRole('img')).not.toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Choose image' })).toHaveFocus()
  })
})
