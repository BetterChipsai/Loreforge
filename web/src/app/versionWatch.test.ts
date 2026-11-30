import '@/i18n'

import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import createFetchClient from 'openapi-fetch'
import { createElement } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import type { paths } from '@/api/schema.gen'
import { UpdatedBanner } from '@/components/UpdatedBanner'

import {
  createVersionWatch,
  isChunkLoadError,
  readPageVersion,
  VERSION_HEADER,
  type VersionWatch,
} from './versionWatch'

const { reloadPage } = vi.hoisted(() => ({ reloadPage: vi.fn() }))
vi.mock('@/lib/reload', () => ({ reloadPage }))

const MESSAGE = 'Loreforge was updated. Reload to continue.'

/** An API client whose server answers every request with `version` in its header, or without one. */
function clientAnsweredBy(watch: VersionWatch, version: () => string | undefined) {
  const fetch = vi.fn(() => {
    const answered = version()
    const headers = new Headers({ 'Content-Type': 'application/json' })
    if (answered !== undefined) headers.set(VERSION_HEADER, answered)
    return Promise.resolve(new Response('{"status":"ok"}', { status: 200, headers }))
  })
  const client = createFetchClient<paths>({ baseUrl: 'http://localhost', fetch })
  client.use(watch.middleware)
  return { client, fetch }
}

function banner(watch: VersionWatch) {
  render(createElement(UpdatedBanner, { watch }))
}

beforeEach(() => {
  reloadPage.mockReset()
})

describe('the version watch', () => {
  it('stays quiet while the server answers with the version the page was loaded from', async () => {
    const watch = createVersionWatch('0.2.0')
    const listener = vi.fn()
    watch.subscribe(listener)
    const { client, fetch } = clientAnsweredBy(watch, () => '0.2.0')
    banner(watch)

    await act(async () => {
      await client.GET('/api/v1/health')
    })
    await act(async () => {
      await client.GET('/api/v1/health')
    })
    expect(fetch).toHaveBeenCalledTimes(2)
    expect(watch.updated()).toBe(false)
    expect(listener).not.toHaveBeenCalled()
    expect(screen.queryByText(MESSAGE)).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Reload' })).not.toBeInTheDocument()
    // The live region is there before anything is said in it.
    expect(screen.getByRole('status')).toBeEmptyDOMElement()
  })

  it('shows the banner once when another version answers, and reloads only when asked', async () => {
    const watch = createVersionWatch('0.2.0')
    const listener = vi.fn()
    watch.subscribe(listener)
    let version = '0.3.0'
    const { client } = clientAnsweredBy(watch, () => version)
    banner(watch)

    let data: unknown
    await act(async () => {
      ;({ data } = await client.GET('/api/v1/health'))
    })
    // The answer itself goes through untouched.
    expect(data).toEqual({ status: 'ok' })
    expect(watch.updated()).toBe(true)
    expect(screen.getByRole('status')).toHaveTextContent(MESSAGE)
    expect(screen.getByRole('region', { name: 'Server updated' })).toBeInTheDocument()

    // Later answers, from this version or any other, change nothing.
    await act(async () => {
      await client.GET('/api/v1/health')
    })
    version = '0.2.0'
    await act(async () => {
      await client.GET('/api/v1/health')
    })
    expect(listener).toHaveBeenCalledTimes(1)
    expect(screen.getAllByText(MESSAGE)).toHaveLength(1)
    expect(reloadPage).not.toHaveBeenCalled()

    await userEvent.click(screen.getByRole('button', { name: 'Reload' }))
    expect(reloadPage).toHaveBeenCalledTimes(1)
  })

  it('remembers the version the last answer that named one came from, also while held', async () => {
    const watch = createVersionWatch('0.2.0')
    expect(watch.answered()).toBeUndefined()
    let version: string | undefined = '0.2.0'
    const { client } = clientAnsweredBy(watch, () => version)
    await client.GET('/api/v1/health')
    expect(watch.answered()).toBe('0.2.0')
    const release = watch.hold()
    version = '0.3.0'
    await client.GET('/api/v1/health')
    expect(watch.answered()).toBe('0.3.0')
    expect(watch.updated()).toBe(false)
    // An answer without the header (a proxy's error page, say) leaves it.
    version = undefined
    await client.GET('/api/v1/health')
    expect(watch.answered()).toBe('0.3.0')
    release()
    expect(watch.updated()).toBe(true)
  })

  it('ignores answers without a version, and a page that names none', async () => {
    const watch = createVersionWatch('0.2.0')
    const { client } = clientAnsweredBy(watch, () => undefined)
    await client.GET('/api/v1/health')
    expect(watch.updated()).toBe(false)

    // The Vite dev server's page names no version.
    const dev = createVersionWatch(undefined)
    const { client: devClient } = clientAnsweredBy(dev, () => '0.3.0')
    await devClient.GET('/api/v1/health')
    expect(dev.updated()).toBe(false)
  })

  it('keeps the banner hidden while something holds it, and shows it once that lets go', async () => {
    const watch = createVersionWatch('0.2.0')
    const { client } = clientAnsweredBy(watch, () => '0.3.0')
    banner(watch)
    let release = () => undefined as void
    act(() => {
      release = watch.hold()
    })

    await act(async () => {
      await client.GET('/api/v1/health')
    })
    expect(watch.updated()).toBe(false)
    expect(screen.queryByText(MESSAGE)).not.toBeInTheDocument()

    let other = () => undefined as void
    act(() => {
      other = watch.hold()
    })
    act(() => release())
    // Released twice counts once.
    act(() => release())
    expect(screen.queryByText(MESSAGE)).not.toBeInTheDocument()
    act(() => other())
    expect(screen.getByText(MESSAGE)).toBeInTheDocument()
  })
})

describe('the page version', () => {
  afterEach(() => {
    for (const meta of document.head.querySelectorAll('meta[name="loreforge-version"]')) meta.remove()
  })

  it('is read from the meta tag the server writes into the page', () => {
    expect(readPageVersion()).toBeUndefined()
    const meta = document.createElement('meta')
    meta.name = 'loreforge-version'
    meta.content = '0.2.0'
    document.head.append(meta)
    expect(readPageVersion()).toBe('0.2.0')
    meta.content = ' '
    expect(readPageVersion()).toBeUndefined()
  })
})

describe('a code chunk that is gone', () => {
  it.each([
    ['Chromium', 'Failed to fetch dynamically imported module: https://wiki.example/assets/a-1.js'],
    ['Firefox', 'error loading dynamically imported module: https://wiki.example/assets/a-1.js'],
    ['Safari', 'Importing a module script failed.'],
    ['Vite', 'Unable to preload CSS for /assets/a-1.css'],
  ])('tells a missing chunk from other errors (%s)', (_browser, message) => {
    expect(isChunkLoadError(new TypeError(message))).toBe(true)
    expect(isChunkLoadError(new Error(`Something else. ${message}`))).toBe(false)
  })

  it('does not take other errors for a missing chunk', () => {
    const named = new Error('Loading chunk 7 failed.')
    named.name = 'ChunkLoadError'
    expect(isChunkLoadError(named)).toBe(true)
    expect(isChunkLoadError(new Error('boom'))).toBe(false)
    expect(isChunkLoadError('Failed to fetch dynamically imported module')).toBe(false)
    expect(isChunkLoadError(undefined)).toBe(false)
  })
})

describe('the app’s API clients', () => {
  /** A server of 0.3.0 answering a page loaded from 0.2.0. */
  const answeredBy030 = vi.fn(() =>
    Promise.resolve(
      new Response('{}', {
        status: 200,
        headers: { 'Content-Type': 'application/json', [VERSION_HEADER]: '0.3.0' },
      }),
    ),
  )

  beforeEach(() => {
    // Each test loads the clients afresh, with the app's watch made for a page of 0.2.0.
    vi.resetModules()
    const meta = document.createElement('meta')
    meta.name = 'loreforge-version'
    meta.content = '0.2.0'
    document.head.append(meta)
  })

  afterEach(() => {
    for (const meta of document.head.querySelectorAll('meta[name="loreforge-version"]')) meta.remove()
  })

  it('tell the app’s watch when another version answered the base client', async () => {
    const { versionWatch } = await import('./versionWatch')
    const { fetchClient } = await import('@/api/client')
    expect(versionWatch.updated()).toBe(false)
    await fetchClient.GET('/api/v1/health', { baseUrl: 'http://localhost', fetch: answeredBy030 })
    expect(versionWatch.updated()).toBe(true)
  })

  it('raise the banner of the sign-in layout too', async () => {
    const { fetchClient } = await import('@/api/client')
    const { AuthLayout } = await import('@/components/AuthLayout')
    const root = createRootRoute({ component: () => createElement(AuthLayout, null, 'Sign in') })
    const router = createRouter({ routeTree: root, history: createMemoryHistory() })
    render(createElement(RouterProvider, { router }))
    expect(await screen.findByText('Sign in')).toBeInTheDocument()
    expect(screen.queryByText(MESSAGE)).not.toBeInTheDocument()
    await act(async () => {
      await fetchClient.GET('/api/v1/health', { baseUrl: 'http://localhost', fetch: answeredBy030 })
    })
    expect(await screen.findByText(MESSAGE)).toBeInTheDocument()
    expect(screen.getByRole('region', { name: 'Server updated' })).toBeInTheDocument()
  })

  it('tell the app’s watch when another version answered the Sourcebooks client', async () => {
    const { versionWatch } = await import('./versionWatch')
    const { ragFetch } = await import('@/modules/rag/api/fetch')
    expect(versionWatch.updated()).toBe(false)
    await ragFetch.GET('/api/v1/rag/status', { baseUrl: 'http://localhost', fetch: answeredBy030 })
    expect(versionWatch.updated()).toBe(true)
  })
})
