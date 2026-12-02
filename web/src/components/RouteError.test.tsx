import '@/i18n'

import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { RouteError } from './RouteError'

const { reloadPage } = vi.hoisted(() => ({ reloadPage: vi.fn() }))
vi.mock('@/lib/reload', () => ({ reloadPage }))

/** A route whose component throws `error` until `failing.now` is false, shown with RouteError. */
function renderFailing(error: Error, failing = { now: true }) {
  const root = createRootRoute({
    component: () => {
      if (failing.now) throw error
      return <p>Loaded</p>
    },
    errorComponent: RouteError,
  })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  render(<RouterProvider router={router} />)
  return failing
}

beforeEach(() => {
  reloadPage.mockReset()
  // React and the router report the thrown errors on the console.
  vi.spyOn(console, 'error').mockImplementation(() => undefined)
  vi.spyOn(console, 'warn').mockImplementation(() => undefined)
})

afterEach(() => {
  vi.restoreAllMocks()
})

describe('the route error', () => {
  it('offers to try again, never showing what went wrong', async () => {
    const failing = renderFailing(new Error('secret details'))
    expect(await screen.findByRole('heading', { name: 'Something went wrong' })).toBeInTheDocument()
    expect(screen.queryByText(/secret details/)).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Reload' })).not.toBeInTheDocument()

    failing.now = false
    await userEvent.click(screen.getByRole('button', { name: 'Try again' }))
    expect(await screen.findByText('Loaded')).toBeInTheDocument()
    expect(reloadPage).not.toHaveBeenCalled()
  })

  it('offers to reload when a part of the app could not be loaded after an update', async () => {
    renderFailing(
      new TypeError('Failed to fetch dynamically imported module: https://wiki.example/assets/page-1.js'),
    )
    expect(await screen.findByRole('heading', { name: 'This page needs a reload' })).toBeInTheDocument()
    expect(
      screen.getByText(
        'Part of Loreforge could not be loaded, most likely because it was updated since you opened this page. Reload to continue.',
      ),
    ).toBeInTheDocument()
    expect(screen.queryByText(/wiki\.example/)).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Try again' })).not.toBeInTheDocument()
    expect(document.title).toContain('This page needs a reload')

    await userEvent.click(screen.getByRole('button', { name: 'Reload' }))
    expect(reloadPage).toHaveBeenCalledTimes(1)
  })
})
