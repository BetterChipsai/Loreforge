import '@/i18n'

import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { JSONContent } from '@tiptap/core'
import { describe, expect, it } from 'vitest'

import { RichText, type RichTextContext } from './RichText'

const TOWER = '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0c'
const FACE = '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0d'
const PAGE = '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0b'

function image(attrs: Record<string, unknown>): JSONContent {
  return { type: 'image', attrs: { alt: null, caption: null, size: 'medium', ...attrs } }
}

/** Renders a document inside a router, since mentions link to pages. */
function renderDoc(content: JSONContent[], context: RichTextContext = { mentions: [] }) {
  const root = createRootRoute({
    component: () => <RichText doc={{ type: 'doc', content }} context={context} />,
  })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  return render(<RouterProvider router={router} />)
}

describe('images in rich text', () => {
  it('render as a figure with alt text and a caption, sized in the column', async () => {
    renderDoc([
      image({ assetId: TOWER, alt: 'The old tower at dusk', caption: 'Seen from the bay', size: 'small' }),
    ])
    const img = await screen.findByRole('img', { name: 'The old tower at dusk' })
    expect(img).toHaveAttribute('src', `/api/v1/assets/${TOWER}/display`)
    expect(img).toHaveAttribute('loading', 'lazy')
    expect(img).toHaveAttribute('decoding', 'async')
    const figure = img.closest('figure')
    expect(figure).toHaveClass('max-w-xs')
    expect(figure?.querySelector('figcaption')).toHaveTextContent('Seen from the bay')
  })

  it('are decorative without alt text, and have no caption unless one is set', async () => {
    const { container } = renderDoc([
      { type: 'paragraph', content: [{ type: 'text', text: 'Before' }] },
      image({ assetId: TOWER, size: 'full' }),
    ])
    await screen.findByText('Before')
    const img = container.querySelector('img')
    expect(img).toHaveAttribute('alt', '')
    expect(screen.queryByRole('img')).toBeNull()
    expect(img?.closest('figure')).toHaveClass('w-full')
    expect(container.querySelector('figcaption')).toBeNull()
  })

  it('render inside the sealed block a DM sees, and nothing without an uploaded image', async () => {
    const { container } = renderDoc([
      {
        type: 'secretBlock',
        attrs: { id: 's', audience: { kind: 'dm' }, label: null },
        content: [image({ assetId: FACE, alt: 'A scarred face' })],
      },
      image({ assetId: 'https://example.com/x.png', alt: 'Not ours' }),
    ])
    const img = await screen.findByRole('img', { name: 'A scarred face' })
    expect(img.closest('.seal')).not.toBeNull()
    expect(container.querySelectorAll('img')).toHaveLength(1)
  })

  it('leave out a file that doesn’t load, keeping the caption', async () => {
    const { container } = renderDoc([
      image({ assetId: TOWER, alt: 'The old tower at dusk', caption: 'Seen from the bay' }),
    ])
    fireEvent.error(await screen.findByRole('img', { name: 'The old tower at dusk' }))
    expect(container.querySelector('img')).toBeNull()
    expect(screen.getByText('Seen from the bay')).toBeInTheDocument()
  })
})

describe('mention previews', () => {
  const mention: JSONContent = {
    type: 'paragraph',
    content: [{ type: 'pageMention', attrs: { pageId: PAGE, label: 'the innkeeper' } }],
  }
  const target = { id: PAGE, title: 'Harrow', slug: 'harrow', kind: 'character' as const }

  it('show the page image’s thumbnail, described by its alt text', async () => {
    const user = userEvent.setup()
    renderDoc([mention], { mentions: [{ ...target, image: { assetId: FACE, alt: 'A scarred face' } }] })
    await user.hover(await screen.findByRole('link', { name: 'the innkeeper' }))
    const thumb = await screen.findByRole('img', { name: 'A scarred face' })
    expect(thumb).toHaveAttribute('src', `/api/v1/assets/${FACE}/thumb`)
  })

  it('fall back to the page title when the image has no alt text', async () => {
    const user = userEvent.setup()
    renderDoc([mention], { mentions: [{ ...target, image: { assetId: FACE } }] })
    await user.hover(await screen.findByRole('link', { name: 'the innkeeper' }))
    expect(await screen.findByRole('img', { name: 'Harrow' })).toHaveAttribute(
      'src',
      `/api/v1/assets/${FACE}/thumb`,
    )
  })

  it('show only the title and summary when the image doesn’t load', async () => {
    const user = userEvent.setup()
    renderDoc([mention], {
      mentions: [{ ...target, summary: 'Keeps the harbor', image: { assetId: FACE, alt: 'A scarred face' } }],
    })
    await user.hover(await screen.findByRole('link', { name: 'the innkeeper' }))
    fireEvent.error(await screen.findByRole('img', { name: 'A scarred face' }))
    expect(screen.queryByRole('img')).toBeNull()
    expect(screen.getByText('Keeps the harbor')).toBeInTheDocument()
  })
})
