import { createHash, randomBytes } from 'node:crypto'
import { createServer, type Server } from 'node:http'
import type { AddressInfo } from 'node:net'

import type { APIRequestContext, ConsoleMessage } from '@playwright/test'

import { expect, expectAccessible, PASSWORD, test } from './fixtures'
import { invitePlayer } from './players'

// Connecting an app over OAuth (ADR-151): a hand-written client registers, sends the DM to the
// consent screen, gets a code on a loopback redirect and uses /mcp with the token.

const ACCEPT = 'application/json, text/event-stream'
const INITIALIZE = {
  jsonrpc: '2.0',
  id: 1,
  method: 'initialize',
  params: { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'e2e', version: '0' } },
}

const b64url = (buffer: Buffer) => buffer.toString('base64url')
const pkce = () => {
  const verifier = b64url(randomBytes(48))
  return { verifier, challenge: b64url(createHash('sha256').update(verifier).digest()) }
}

let callbacks: URL[] = []
let callbackServer: Server
let redirectUri = ''

test.beforeAll(async () => {
  callbackServer = createServer((request, response) => {
    callbacks.push(new URL(request.url ?? '/', 'http://127.0.0.1'))
    response.setHeader('content-type', 'text/plain')
    response.end('client callback')
  })
  await new Promise<void>((resolve) => callbackServer.listen(0, '127.0.0.1', resolve))
  redirectUri = `http://127.0.0.1:${(callbackServer.address() as AddressInfo).port}/callback`
})
test.afterAll(async () => {
  await new Promise((resolve) => callbackServer.close(resolve))
})
test.beforeEach(() => {
  callbacks = []
})

async function setAgentAccess(api: APIRequestContext, origin: string, enabled: boolean) {
  const response = await api.put('/api/v1/admin/agent-access', {
    data: { enabled },
    headers: { Origin: origin },
  })
  expect(response.ok(), await response.text()).toBe(true)
}

async function register(client: APIRequestContext, name: string, redirect = redirectUri) {
  const response = await client.post('/oauth/register', {
    data: {
      client_name: name,
      redirect_uris: [redirect],
      token_endpoint_auth_method: 'none',
      grant_types: ['authorization_code', 'refresh_token'],
      response_types: ['code'],
    },
  })
  expect(response.status(), await response.text()).toBe(201)
  return ((await response.json()) as { client_id: string }).client_id
}

function authorizeQuery(
  clientId: string,
  challenge: string,
  origin: string,
  extra: Record<string, string> = {},
) {
  return new URLSearchParams({
    response_type: 'code',
    client_id: clientId,
    redirect_uri: redirectUri,
    code_challenge: challenge,
    code_challenge_method: 'S256',
    scope: 'read write',
    state: 'state-123',
    resource: `${origin}/mcp`,
    ...extra,
  }).toString()
}

const tokenRequest = (client: APIRequestContext, form: Record<string, string>) =>
  client.post('/oauth/token', { form })

const mcp = (client: APIRequestContext, token: string) =>
  client.post('/mcp', {
    headers: { Authorization: `Bearer ${token}`, Accept: ACCEPT, 'Content-Type': 'application/json' },
    data: INITIALIZE,
  })

test.describe('OAuth for /mcp', () => {
  test.beforeEach(async ({ request, baseURL }) => {
    await setAgentAccess(request, baseURL ?? '', true)
  })
  test.afterEach(async ({ request, baseURL }) => {
    await setAgentAccess(request, baseURL ?? '', false)
  })

  test('discovery points a client to the metadata of this instance', async ({ playwright, baseURL }) => {
    const origin = baseURL ?? ''
    const client = await playwright.request.newContext({ baseURL: origin })
    try {
      const challenge = await client.post('/mcp', {
        headers: { Accept: ACCEPT, 'Content-Type': 'application/json' },
        data: INITIALIZE,
      })
      expect(challenge.status()).toBe(401)
      expect(challenge.headers()['www-authenticate']).toContain(
        `resource_metadata="${origin}/.well-known/oauth-protected-resource/mcp"`,
      )
      const resource = (await (await client.get('/.well-known/oauth-protected-resource/mcp')).json()) as {
        resource: string
        authorization_servers: string[]
      }
      expect(resource.resource).toBe(`${origin}/mcp`)
      expect(resource.authorization_servers).toEqual([origin])
      const server = (await (await client.get('/.well-known/oauth-authorization-server')).json()) as {
        issuer: string
        authorization_endpoint: string
        code_challenge_methods_supported: string[]
      }
      expect(server.issuer).toBe(origin)
      expect(server.authorization_endpoint).toBe(`${origin}/oauth/authorize`)
      expect(server.code_challenge_methods_supported).toEqual(['S256'])
    } finally {
      await client.dispose()
    }
  })

  test('the DM approves an app, which uses /mcp, refreshes and is revoked', async ({
    page,
    playwright,
    baseURL,
  }, testInfo) => {
    const origin = baseURL ?? ''
    const name = `Claude ${testInfo.project.name}`
    const client = await playwright.request.newContext({ baseURL: origin })
    try {
      const clientId = await register(client, name)
      const { verifier, challenge } = pkce()
      const response = await page.goto(`/oauth/authorize?${authorizeQuery(clientId, challenge, origin)}`)
      const headers = response?.headers() ?? {}
      expect(headers['content-security-policy']).toContain("frame-ancestors 'none'")
      expect(headers['referrer-policy']).toBe('no-referrer')
      expect(headers['cross-origin-opener-policy']).toBe('unsafe-none')

      await expect(page.getByRole('heading', { level: 1 })).toContainText(`Connect ${name} to Loreforge?`)
      await expect(page.getByText(new URL(redirectUri).host, { exact: true })).toBeVisible()
      await expect(page.getByText(/can't verify this app/)).toBeVisible()
      await expect(page.getByText('Signed in as The Game Master (DM).')).toBeVisible()
      const publish = page.getByRole('checkbox', { name: /Also show content to players/ })
      const write = page.getByRole('checkbox', { name: /Create and edit pages/ })
      await expect(publish).not.toBeChecked()
      await expect(write).not.toBeChecked()
      const read = page.getByRole('checkbox', { name: /Read what you can see/ })
      await expect(read).toBeChecked()
      await expect(read).toBeDisabled()
      await expectAccessible(page)
      // No horizontal scroll, even at phone width.
      expect(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= document.documentElement.clientWidth,
        ),
      ).toBe(true)

      await write.check()
      await page.getByRole('button', { name: 'Approve' }).click()
      await page.waitForURL(/\/callback\?/)

      expect(callbacks).toHaveLength(1)
      const callback = callbacks[0]!
      const code = callback.searchParams.get('code') ?? ''
      expect(code).toMatch(/^lfc_/)
      expect(callback.searchParams.get('state')).toBe('state-123')
      expect(callback.searchParams.get('iss')).toBe(origin)

      const exchange = () =>
        tokenRequest(client, {
          grant_type: 'authorization_code',
          code,
          redirect_uri: redirectUri,
          client_id: clientId,
          code_verifier: verifier,
          resource: `${origin}/mcp`,
        })
      const issued = await exchange()
      expect(issued.status(), await issued.text()).toBe(200)
      const tokens = (await issued.json()) as { access_token: string; refresh_token: string }
      expect((await mcp(client, tokens.access_token)).status()).toBe(200)

      await page.goto('/account')
      const row = page.getByRole('listitem').filter({ hasText: name })
      await expect(row).toContainText(new URL(redirectUri).host)
      await expect(row).toContainText('Reads and edits')
      await expect(page.getByRole('heading', { name: 'Connected apps' })).toBeVisible()

      // Refresh rotates; reusing the old refresh token ends the whole grant.
      const refreshed = await tokenRequest(client, {
        grant_type: 'refresh_token',
        refresh_token: tokens.refresh_token,
        client_id: clientId,
      })
      expect(refreshed.status(), await refreshed.text()).toBe(200)
      const next = (await refreshed.json()) as { access_token: string; refresh_token: string }
      expect((await mcp(client, next.access_token)).status()).toBe(200)
      const reused = await tokenRequest(client, {
        grant_type: 'refresh_token',
        refresh_token: tokens.refresh_token,
        client_id: clientId,
      })
      expect(reused.status()).toBe(400)
      expect(((await reused.json()) as { error: string }).error).toBe('invalid_grant')
      expect((await mcp(client, next.access_token)).status()).toBe(401)
      // A code works once; replaying it is refused.
      expect((await exchange()).status()).toBe(400)

      // Connecting is one visit to the consent screen, one approval and one code exchange.
      const connect = async () => {
        const flow = pkce()
        callbacks = []
        await page.goto(`/oauth/authorize?${authorizeQuery(clientId, flow.challenge, origin)}`)
        await page.getByRole('button', { name: 'Approve' }).click()
        await page.waitForURL(/\/callback\?/)
        const next = {
          grant_type: 'authorization_code',
          code: callbacks[0]?.searchParams.get('code') ?? '',
          redirect_uri: redirectUri,
          client_id: clientId,
          code_verifier: flow.verifier,
        }
        const response = await tokenRequest(client, next)
        expect(response.status(), await response.text()).toBe(200)
        return { next, access: ((await response.json()) as { access_token: string }).access_token }
      }

      // Replaying a code ends the grant that code made.
      const made = await connect()
      expect((await mcp(client, made.access)).status()).toBe(200)
      expect((await tokenRequest(client, made.next)).status()).toBe(400)
      expect((await mcp(client, made.access)).status()).toBe(401)

      // Connecting again replaces the earlier grant of the same app: one row, and only the
      // newest token works.
      const earlier = await connect()
      expect((await mcp(client, earlier.access)).status()).toBe(200)
      const live = (await connect()).access
      expect((await mcp(client, earlier.access)).status()).toBe(401)
      expect((await mcp(client, live)).status()).toBe(200)

      await page.goto('/account')
      await expect(page.getByRole('listitem').filter({ hasText: name })).toHaveCount(1)
      await page.getByRole('button', { name: `Revoke access for ${name}` }).click()
      await page.getByRole('dialog').getByRole('button', { name: 'Revoke' }).click()
      await expect(page.getByRole('listitem').filter({ hasText: name })).toHaveCount(0)
      expect((await mcp(client, live)).status()).toBe(401)
    } finally {
      await client.dispose()
    }
  })

  test('with agent access off the consent screen says it is not available', async ({
    page,
    request,
    playwright,
    baseURL,
  }) => {
    const origin = baseURL ?? ''
    const client = await playwright.request.newContext({ baseURL: origin })
    try {
      const clientId = await register(client, 'Off client')
      await setAgentAccess(request, origin, false)
      await page.goto(`/oauth/authorize?${authorizeQuery(clientId, pkce().challenge, origin)}`)
      await expect(page.getByText(/AI agent access is switched off/)).toBeVisible()
      await expect(page.getByRole('button', { name: 'Approve' })).toHaveCount(0)
      expect((await client.post('/mcp', { data: INITIALIZE })).status()).toBe(404)
    } finally {
      await client.dispose()
    }
  })

  test('an unregistered redirect shows an error and sends the browser nowhere', async ({
    page,
    playwright,
    baseURL,
  }) => {
    const origin = baseURL ?? ''
    const client = await playwright.request.newContext({ baseURL: origin })
    try {
      const clientId = await register(client, 'Careful client')
      const requested: string[] = []
      page.on('request', (request) => requested.push(request.url()))
      const query = authorizeQuery(clientId, pkce().challenge, origin, {
        redirect_uri: 'https://evil.example/callback',
      })
      await page.goto(`/oauth/authorize?${query}`)
      await expect(page.getByText("This connection link isn't valid")).toBeVisible()
      await expect(page.getByRole('button', { name: 'Approve' })).toHaveCount(0)
      await expect(page.getByRole('main').getByRole('button')).toHaveCount(0)
      expect(new URL(page.url()).origin).toBe(origin)
      expect(requested.filter((url) => new URL(url).hostname === 'evil.example')).toEqual([])
      expect(callbacks).toEqual([])
      await expectAccessible(page)
    } finally {
      await client.dispose()
    }
  })

  test('a rejected request waits for the person, a wrong resource is refused, deny returns an error', async ({
    page,
    playwright,
    baseURL,
  }) => {
    const origin = baseURL ?? ''
    const client = await playwright.request.newContext({ baseURL: origin })
    try {
      const clientId = await register(client, 'Strict client')

      await page.goto(
        `/oauth/authorize?${authorizeQuery(clientId, pkce().challenge, origin, { code_challenge_method: 'plain' })}`,
      )
      await expect(page.getByText("The app's request can't be approved")).toBeVisible()
      await page.waitForTimeout(500)
      expect(callbacks).toEqual([])
      await expect(page.getByRole('button', { name: 'Approve' })).toHaveCount(0)

      await page.goto(
        `/oauth/authorize?${authorizeQuery(clientId, pkce().challenge, origin, { resource: 'https://other.example/mcp' })}`,
      )
      await expect(page.getByText("The app's request can't be approved")).toBeVisible()
      expect(callbacks).toEqual([])

      await page.goto(`/oauth/authorize?${authorizeQuery(clientId, pkce().challenge, origin)}`)
      await page.getByRole('button', { name: 'Deny' }).click()
      await page.waitForURL(/\/callback\?/)
      const callback = callbacks[0]!
      expect(callback.searchParams.get('error')).toBe('access_denied')
      expect(callback.searchParams.get('state')).toBe('state-123')
      expect(callback.searchParams.get('iss')).toBe(origin)
      expect(callback.searchParams.get('code')).toBeNull()
    } finally {
      await client.dispose()
    }
  })

  test('signed out, the person signs in and lands on the same consent screen', async ({
    browser,
    playwright,
    baseURL,
  }, testInfo) => {
    const origin = baseURL ?? ''
    const client = await playwright.request.newContext({ baseURL: origin })
    const context = await browser.newContext({
      ...testInfo.project.use,
      storageState: { cookies: [], origins: [] },
    })
    try {
      const clientId = await register(client, 'Round trip')
      const query = authorizeQuery(clientId, pkce().challenge, origin, { state: 'a'.repeat(300) })
      const page = await context.newPage()
      const response = await page.goto(`/oauth/authorize?${query}`)
      expect(response?.status()).toBe(200)
      await expect(page).toHaveURL(/\/login\?redirect=/)
      await page.getByLabel('Username').fill('gamemaster')
      await page.getByLabel('Password').fill(PASSWORD)
      await page.getByRole('button', { name: 'Sign in' }).click()
      await expect(page.getByRole('button', { name: 'Approve' })).toBeVisible()
      expect(new URL(page.url()).pathname).toBe('/oauth/authorize')
      expect(new URL(page.url()).search.slice(1)).toBe(query)
    } finally {
      await context.close()
      await client.dispose()
    }
  })

  test('a state that looks like a number comes back exactly, through sign-in and consent', async ({
    browser,
    playwright,
    baseURL,
  }, testInfo) => {
    const origin = baseURL ?? ''
    const client = await playwright.request.newContext({ baseURL: origin })
    try {
      const clientId = await register(client, 'Numeric state')
      for (const state of ['1e3', '1.50', '12345678901234567890']) {
        const context = await browser.newContext({
          ...testInfo.project.use,
          storageState: { cookies: [], origins: [] },
        })
        try {
          callbacks = []
          const page = await context.newPage()
          const query = authorizeQuery(clientId, pkce().challenge, origin, { state })
          await page.goto(`/oauth/authorize?${query}`)
          await expect(page).toHaveURL(/\/login\?redirect=/)
          await page.getByLabel('Username').fill('gamemaster')
          await page.getByLabel('Password').fill(PASSWORD)
          await page.getByRole('button', { name: 'Sign in' }).click()
          await expect(page.getByRole('button', { name: 'Approve' })).toBeVisible()
          await page.getByRole('button', { name: 'Approve' }).click()
          await page.waitForURL(/\/callback\?/)
          expect(callbacks.at(-1)?.searchParams.get('state'), state).toBe(state)
        } finally {
          await context.close()
        }
      }
    } finally {
      await client.dispose()
    }
  })

  test('the sign-in page on the way back keeps the opener and sends no referrer, like the consent page', async ({
    browser,
    baseURL,
  }, testInfo) => {
    const context = await browser.newContext({
      ...testInfo.project.use,
      storageState: { cookies: [], origins: [] },
    })
    try {
      const page = await context.newPage()
      const login = await page.goto(`/login?redirect=${encodeURIComponent('/oauth/authorize?client_id=x')}`)
      const headers = login?.headers() ?? {}
      expect(headers['cross-origin-opener-policy']).toBe('unsafe-none')
      expect(headers['referrer-policy']).toBe('no-referrer')
      // Any other sign-in link stays isolated.
      const plain = await page.goto('/login?redirect=%2Fpages%2Foauth-notes')
      expect(plain?.headers()['cross-origin-opener-policy']).toBe('same-origin')
      expect(new URL(page.url()).origin).toBe(baseURL ?? '')
    } finally {
      await context.close()
    }
  })

  test('a player can grant only read, and the server refuses more', async ({
    request,
    browser,
    playwright,
    baseURL,
  }, testInfo) => {
    test.skip(testInfo.project.name === 'mobile', 'The player flow is the same; desktop covers it.')
    const origin = baseURL ?? ''
    const client = await playwright.request.newContext({ baseURL: origin })
    const player = await invitePlayer(
      request,
      browser,
      testInfo,
      origin,
      `oauth-${Date.now().toString(36)}`,
      'Oauth Player',
    )
    try {
      const clientId = await register(client, 'Player client')
      const query = authorizeQuery(clientId, pkce().challenge, origin)
      const page = await player.context.newPage()
      await page.goto(`/oauth/authorize?${query}`)
      await expect(page.getByRole('button', { name: 'Approve' })).toBeVisible()
      await expect(page.getByRole('checkbox')).toHaveCount(1)

      const forged = await player.context.request.post('/api/v1/oauth/consent/decision', {
        data: { query, decision: 'approve', scopes: ['read', 'write'] },
        headers: { Origin: origin },
      })
      expect(forged.status()).toBe(422)
      expect(callbacks).toEqual([])

      await page.getByRole('button', { name: 'Approve' }).click()
      await page.waitForURL(/\/callback\?/)
      expect(callbacks[0]?.searchParams.get('code')).toMatch(/^lfc_/)
    } finally {
      await player.context.close()
      await client.dispose()
    }
  })

  test('the consent screen cannot be framed', async ({ browser, playwright, baseURL }, testInfo) => {
    const origin = baseURL ?? ''
    const client = await playwright.request.newContext({ baseURL: origin })
    // Its own page: the blocked frame is logged as a CSP violation, which is the point here and
    // would fail the guard on the test's page.
    const context = await browser.newContext({ ...testInfo.project.use, storageState: undefined })
    try {
      const clientId = await register(client, 'Framer')
      const url = `${origin}/oauth/authorize?${authorizeQuery(clientId, pkce().challenge, origin)}`
      const page = await context.newPage()
      const blocked = page.waitForEvent('console', {
        predicate: (message: ConsoleMessage) => /frame-ancestors/.test(message.text()),
        timeout: 10_000,
      })
      await page.goto(`${origin}/login`)
      await page.setContent(`<iframe src="${url}" width="800" height="600"></iframe>`)
      await blocked
      const frame = page.frames().find((candidate) => candidate !== page.mainFrame())
      expect(frame?.url().startsWith(origin) ?? false).toBe(false)
    } finally {
      await context.close()
      await client.dispose()
    }
  })
})
