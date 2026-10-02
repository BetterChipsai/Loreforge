import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import { AssetImage } from './AssetImage'

describe('AssetImage', () => {
  it('loads the asked-for file lazily, with its description', () => {
    render(<AssetImage assetId="a1" alt="A grey-eyed man" variant="thumb" />)
    const image = screen.getByRole('img', { name: 'A grey-eyed man' })
    expect(image).toHaveAttribute('src', '/api/v1/assets/a1/thumb')
    expect(image).toHaveAttribute('loading', 'lazy')
    expect(image).toHaveAttribute('decoding', 'async')
  })

  it('shows nothing in place of a file that does not load', () => {
    const { container } = render(<AssetImage assetId="a1" alt="A grey-eyed man" />)
    fireEvent.error(screen.getByRole('img'))
    expect(container).toBeEmptyDOMElement()
  })

  it('shows the fallback it is given instead, and tries again for another image', () => {
    const { rerender } = render(<AssetImage assetId="a1" alt="Harrow" fallback={<p>Image unavailable</p>} />)
    fireEvent.error(screen.getByRole('img'))
    expect(screen.getByText('Image unavailable')).toBeInTheDocument()

    rerender(<AssetImage assetId="a2" alt="Harrow" fallback={<p>Image unavailable</p>} />)
    expect(screen.getByRole('img', { name: 'Harrow' })).toHaveAttribute('src', '/api/v1/assets/a2/display')
  })
})
