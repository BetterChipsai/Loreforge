import type { APIRequestContext, Page } from '@playwright/test'

import { expect, expectAccessible, test, watchCsp } from '../e2e/fixtures'
import { invitePlayer } from '../e2e/players'
import {
  ask,
  buildWorld,
  expectNoHorizontalScroll,
  forgetModelRequests,
  modelRequests,
  openAssistantFromNav,
  startChat,
  waitForSearch,
} from './helpers'

// ADR-155: the Claude API as the Assistant's cloud model, against a fake (fake-claude.mjs) that the
// server reaches through LOREFORGE_DEV_CLOUD_URL. The server is shared with the other assistant
// specs, which run on the hand-set fake Ollama: this one turns the cloud model on and always turns
// it off and removes the key again.

const claude = process.env.LOREFORGE_E2E_CLAUDE_FAKE ?? 'http://127.0.0.1:18482'
const MODULE = '/api/v1/admin/modules/assistant'

interface Received {
  method: string
  path: string
  headers: Record<string, string | undefined>
  body: Record<string, unknown> | null
}

async function claudeRequests(api: APIRequestContext): Promise<Received[]> {
  const response = await api.get(`${claude}/__requests`)
  expect(response.ok()).toBe(true)
  return (await response.json()) as Received[]
}

async function reject(api: APIRequestContext, on: boolean): Promise<void> {
  const response = await api.put(`${claude}/__reject`, { data: { on } })
  expect(response.status()).toBe(204)
}

/** The cloud model off and the key gone, whatever a test did. */
async function restore(page: Page, origin: string): Promise<void> {
  const headers = { Origin: origin }
  await reject(page.request, false)
  await page.request.put(`${MODULE}/cloud`, { data: { enabled: false }, headers })
  await page.request.delete(`${MODULE}/cloud/key`, { headers })
  await page.request.delete(`${claude}/__requests`)
}

const runOf = (project: string) => `${project}${Date.now().toString(36)}`

test('a DM turns the cloud model on, a player chats with it, and the key stays on the server', async ({
  page,
  browser,
  isMobile,
}, testInfo) => {
  test.setTimeout(180_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const key = `sk-ant-e2e-${run}-0123456789abcdef`
  const world = await buildWorld(page.request, origin, run)
  const player = await invitePlayer(page.request, browser, testInfo, origin, `cloud-${run}`, `Cloud ${run}`)
  await waitForSearch(player.context.request, world.visibleToken, world.visible.title)

  // What the browser sends and receives: the key goes out once, in the save, and never comes back.
  const sentWithKey: string[] = []
  const leaks: string[] = []
  const checks: Array<Promise<void>> = []
  page.on('request', (request) => {
    if ((request.postData() ?? '').includes(key))
      sentWithKey.push(`${request.method()} ${new URL(request.url()).pathname}`)
  })
  page.on('response', (response) => {
    if (!response.url().includes('/api/')) return
    checks.push(
      response
        .text()
        .then((text) => {
          if (text.includes(key)) leaks.push(response.url())
        })
        .catch(() => undefined),
    )
  })

  try {
    await page.request.delete(`${claude}/__requests`)
    await page.goto('/admin/modules')
    const card = page.getByRole('region', { name: 'Assistant', exact: true })
    const cloud = card.getByRole('region', { name: 'Cloud model' })

    // Off by default, with its warning on the page before anything is switched.
    const toggle = cloud.getByRole('switch', { name: 'Use the Claude API' })
    await expect(toggle).toHaveAttribute('aria-checked', 'false')
    await expect(toggle).toBeDisabled()
    const warning = cloud.getByRole('status').filter({ hasText: 'sends text outside your network' })
    await expect(warning).toContainText('Players are told on the chat page')
    await expect(warning).toContainText('DM suggestions')
    await expectAccessible(page)

    // Save the key: the field is write only and empty afterwards.
    const field = cloud.getByLabel('API key')
    await expect(field).toHaveAttribute('type', 'password')
    await field.fill(key)
    await cloud.getByRole('button', { name: 'Save key' }).click()
    await expect(cloud.getByText('Key saved, ends in cdef.')).toBeVisible()
    await expect(cloud.getByLabel('API key')).toHaveCount(0)

    // Test the key: the fake sees it in x-api-key and the page says so in a fixed sentence.
    await cloud.getByRole('button', { name: 'Test key' }).click()
    await expect(cloud.getByText('Anthropic accepts the key and the model.')).toBeVisible()
    await expect(toggle).toBeEnabled()

    // Turning it on needs the box ticked in the same dialog.
    await toggle.click()
    const dialog = page.getByRole('dialog', { name: 'Send chats to Anthropic?' })
    await expect(dialog.getByRole('button', { name: 'Send chats to Anthropic' })).toBeDisabled()
    await expectAccessible(page)
    await dialog.getByRole('checkbox').check()
    await dialog.getByRole('button', { name: 'Send chats to Anthropic' }).click()
    await expect(dialog).toBeHidden()
    await expect(toggle).toHaveAttribute('aria-checked', 'true')
    await expect(cloud.getByText('Cloud: chats go to Anthropic')).toBeVisible()
    await expectNoHorizontalScroll(page)

    // A player chats: the answer comes from the fake Claude, and the page says where it went.
    await forgetModelRequests(page.request)
    await page.request.delete(`${claude}/__requests`)
    const playerPage = await player.context.newPage()
    const playerCsp = await watchCsp(playerPage)
    await openAssistantFromNav(playerPage, isMobile)
    await expect(playerPage.getByText(/Cloud model: what you type here/)).toContainText('sent to Anthropic')
    await startChat(playerPage, isMobile)
    await ask(playerPage, `${world.visibleToken}: who runs it?`)
    await expect(playerPage.getByRole('link', { name: `Looked up: ${world.visible.title}` })).toBeVisible({
      timeout: 30_000,
    })
    await expect(
      playerPage.getByText(`Here is what the cloud says about ${world.visible.title}.`),
    ).toBeVisible()
    await expectAccessible(playerPage)

    // The DM sees the same line.
    await openAssistantFromNav(page, isMobile)
    await expect(page.getByText(/Cloud model: what you type here/)).toBeVisible()

    // What left the server: the key in the header, no sampling fields, nothing hidden from the player.
    const received = (await claudeRequests(page.request)).filter((request) => request.path === '/v1/messages')
    expect(received.length).toBeGreaterThanOrEqual(3)
    for (const request of received) {
      expect(request.headers['x-api-key']).toBe(key)
      expect(request.headers['anthropic-version']).toBeTruthy()
      for (const field of ['temperature', 'top_p', 'top_k']) expect(request.body).not.toHaveProperty(field)
    }
    const sent = JSON.stringify(received.map((request) => request.body))
    expect(sent).toContain(world.openWord)
    expect(sent).not.toContain(world.secretWord)
    expect(sent).not.toContain(world.secretToken)
    expect(sent).not.toContain(key)
    // Nothing went to the local model while the cloud one answered.
    expect(await modelRequests(page.request)).toEqual([])

    // A question the secret page would answer if visibility were ignored: the fake searches for the
    // secret page's own token, the search finds nothing for the player, and nothing of the page leaves.
    await page.request.delete(`${claude}/__requests`)
    await playerPage
      .getByRole('textbox', { name: 'Your message' })
      .fill(`${world.secretToken}: what is in it?`)
    await playerPage.getByRole('textbox', { name: 'Your message' }).press('Enter')
    await expect(playerPage.getByText('I found nothing.')).toBeVisible({ timeout: 30_000 })
    const secretReceived = (await claudeRequests(page.request)).filter(
      (request) => request.path === '/v1/messages',
    )
    expect(secretReceived.length).toBeGreaterThanOrEqual(2)
    const secretSent = JSON.stringify(secretReceived.map((request) => request.body))
    expect(secretSent).not.toContain(world.secretWord)
    expect(secretSent).not.toContain(world.secret.title)
    expect(secretSent).not.toContain(world.secret.id)

    // A rejected key: the player sees the fixed message and the DM the fixed state, never upstream's words.
    await reject(page.request, true)
    await playerPage.getByRole('textbox', { name: 'Your message' }).fill(`${world.visibleToken}: and again?`)
    await playerPage.getByRole('textbox', { name: 'Your message' }).press('Enter')
    await expect(playerPage.getByText('The assistant couldn’t answer. Try again.')).toBeVisible({
      timeout: 30_000,
    })
    await expect(playerPage.locator('body')).not.toContainText('UPSTREAM-SENTINEL')
    await page.goto('/admin/modules')
    await expect(page.getByText('Anthropic rejected the key. Replace it.')).toBeVisible()
    await expect(page.locator('body')).not.toContainText('UPSTREAM-SENTINEL')
    await reject(page.request, false)

    // Switching it off needs no confirmation, and chats return to the local model at once.
    const toggleAgain = page
      .getByRole('region', { name: 'Assistant', exact: true })
      .getByRole('region', { name: 'Cloud model' })
      .getByRole('switch', { name: 'Use the Claude API' })
    await toggleAgain.click()
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(toggleAgain).toHaveAttribute('aria-checked', 'false')
    await expect(page.getByText('Cloud: chats go to Anthropic')).toHaveCount(0)

    await page.request.delete(`${claude}/__requests`)
    await playerPage.goto('/assistant')
    await expect(playerPage.getByText(/Cloud model: what you type here/)).toHaveCount(0)
    await startChat(playerPage, isMobile)
    await ask(playerPage, `${world.visibleToken}: once more?`)
    await expect(
      playerPage.getByText(`Here is what the wiki says about ${world.visible.title}.`),
    ).toBeVisible({ timeout: 30_000 })
    expect((await modelRequests(page.request)).length).toBeGreaterThan(0)
    expect((await claudeRequests(page.request)).filter((request) => request.path === '/v1/messages')).toEqual(
      [],
    )

    // The key is on the server only: not in the page, not in this browser's storage, not in an answer.
    expect(await page.locator('body').innerHTML()).not.toContain(key)
    const stored = await page.evaluate(
      () => JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage }),
    )
    expect(stored).not.toContain(key)
    expect(await (await page.request.get(MODULE)).text()).not.toContain(key)
    await Promise.all(checks)
    expect(leaks).toEqual([])
    expect(sentWithKey).toEqual([`PUT ${MODULE}/cloud`])
    expect(await playerCsp(), 'Content-Security-Policy violations on the player page').toEqual([])
  } finally {
    await restore(page, origin)
    await player.context.close()
  }
})

test('removing the key turns the cloud model off at once', async ({ page }, testInfo) => {
  test.setTimeout(60_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const key = `sk-ant-e2e-${run}-fedcba9876543210`
  try {
    const headers = { Origin: origin }
    const saved = await page.request.put(`${MODULE}/cloud`, { data: { key }, headers })
    expect(saved.ok(), await saved.text()).toBe(true)
    const on = await page.request.put(`${MODULE}/cloud`, {
      data: { enabled: true, acknowledge: true },
      headers,
    })
    expect(on.ok(), await on.text()).toBe(true)

    await page.goto('/admin/modules')
    const cloud = page.getByRole('region', { name: 'Cloud model' })
    await expect(cloud.getByText('Cloud: chats go to Anthropic')).toBeVisible()
    await cloud.getByRole('button', { name: 'Remove key' }).click()
    const dialog = page.getByRole('dialog', { name: 'Remove the API key?' })
    await dialog.getByRole('button', { name: 'Remove key' }).click()
    await expect(dialog).toBeHidden()
    await expect(cloud.getByText('No key saved yet.')).toBeVisible()
    await expect(cloud.getByRole('switch', { name: 'Use the Claude API' })).toHaveAttribute(
      'aria-checked',
      'false',
    )
    const status = (await (await page.request.get('/api/v1/chat/status')).json()) as { cloud: boolean }
    expect(status.cloud).toBe(false)
  } finally {
    await restore(page, origin)
  }
})
