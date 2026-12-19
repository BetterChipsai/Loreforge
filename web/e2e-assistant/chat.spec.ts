import type { Page } from '@playwright/test'

import { expect, expectAccessible, test } from '../e2e/fixtures'
import { invitePlayer } from '../e2e/players'
import {
  ask,
  buildWorld,
  expectNoHorizontalScroll,
  forgetModelRequests,
  hidePage,
  modelRequests,
  openAssistantFromNav,
  startChat,
  waitForSearch,
} from './helpers'

// ADR-149: the built-in assistant. The server runs the chat against a fake Ollama that calls the
// wiki's tools as the signed-in viewer and streams a fixed answer. Every test fails on a CSP
// violation (fixtures): the stream is a same-origin fetch, so none is expected.

const runOf = (project: string) => `${project}${Date.now().toString(36)}`

/** The conversation id in the address (`?c=`). */
function chatId(page: Page): string {
  return new URL(page.url()).searchParams.get('c') ?? ''
}

test('a player asks, the model looks a page up, the answer streams and the step links to the page', async ({
  page,
  browser,
  isMobile,
}, testInfo) => {
  test.setTimeout(120_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const world = await buildWorld(page.request, origin, run)
  const player = await invitePlayer(page.request, browser, testInfo, origin, `reader-${run}`, `Reader ${run}`)
  await waitForSearch(player.context.request, world.visibleToken, world.visible.title)
  await forgetModelRequests(page.request)

  const playerPage = await player.context.newPage()
  // The entry is in the navigation for the player, and for the DM.
  await openAssistantFromNav(playerPage, isMobile)
  await page.goto('/')
  if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
  await expect(page.getByRole('link', { name: 'Assistant' })).toBeVisible()

  await expect(playerPage.getByText(/Your chats are private to you/)).toBeVisible()
  await startChat(playerPage, isMobile)
  await expectAccessible(playerPage)
  await ask(playerPage, `${world.visibleToken}: who runs it?`)

  const step = playerPage.getByRole('link', { name: `Looked up: ${world.visible.title}` })
  await expect(step).toBeVisible({ timeout: 20_000 })
  await expect(playerPage.getByText(`Here is what the wiki says about ${world.visible.title}.`)).toBeVisible()
  await expect(playerPage.getByRole('button', { name: 'Send' })).toBeVisible()
  // ADR-160: the page the answer names is a link, and the model's words before each lookup are gone.
  const log = playerPage.getByRole('log', { name: 'Conversation' })
  const named = log.getByRole('link', { name: world.visible.title, exact: true })
  await expect(named).toBeVisible()
  await expect(named).toHaveAttribute('href', new RegExp(world.visible.id))
  await expect(playerPage.getByText('Let me look in the wiki.')).toHaveCount(0)
  await expectAccessible(playerPage)
  await expectNoHorizontalScroll(playerPage)
  const id = chatId(playerPage)
  expect(id).not.toBe('')

  // The model got a fixed prompt without wiki content, and nothing the player can't see.
  const sent = await modelRequests(page.request)
  expect(sent.length).toBeGreaterThanOrEqual(3)
  const systems = new Set(sent.map((request) => request.messages[0]?.content))
  expect(systems.size).toBe(1)
  const system = [...systems][0] ?? ''
  expect(system).not.toContain(world.visible.title)
  expect(system).not.toContain(world.openWord)
  expect(JSON.stringify(sent)).not.toContain(world.secretWord)
  expect(JSON.stringify(sent)).toContain(world.openWord)

  // The step leads to the page.
  await step.click()
  await expect(playerPage.getByRole('heading', { level: 1, name: world.visible.title })).toBeVisible()
  expect(new URL(playerPage.url()).pathname).toContain(world.visible.id)

  // A reload keeps the chat: it is stored, and the step is still a link.
  await playerPage.goto(`/assistant?c=${id}`)
  await expect(playerPage.getByRole('link', { name: `Looked up: ${world.visible.title}` })).toBeVisible()
  await expect(playerPage.getByText(`Here is what the wiki says about ${world.visible.title}.`)).toBeVisible()
  await expectNoHorizontalScroll(playerPage)
  if (isMobile) await expect(playerPage.getByRole('button', { name: 'All conversations' })).toBeVisible()

  // Nobody else reaches it: the DM gets the same answer as for a chat that doesn't exist.
  await page.goto(`/assistant?c=${id}`)
  await expect(page.getByText('That chat is not available.')).toBeVisible()
  const direct = await page.request.get(`/api/v1/chat/conversations/${id}`)
  expect(direct.status()).toBe(404)

  // The DM takes the page back: the stored step stays as words, without a link.
  await hidePage(page.request, origin, world.visible.id)
  await playerPage.reload()
  await expect(playerPage.getByText(`Looked up: ${world.visible.title}`)).toBeVisible()
  await expect(playerPage.getByRole('link', { name: `Looked up: ${world.visible.title}` })).toHaveCount(0)
  // So does the answer's link: the title stays as words.
  await expect(playerPage.getByText(`Here is what the wiki says about ${world.visible.title}.`)).toBeVisible()
  await expect(
    playerPage
      .getByRole('log', { name: 'Conversation' })
      .getByRole('link', { name: world.visible.title, exact: true }),
  ).toHaveCount(0)

  // What only the DM can see never reaches the model: the search finds nothing.
  await forgetModelRequests(page.request)
  await playerPage.getByRole('textbox', { name: 'Your message' }).fill(`${world.secretToken}: what is in it?`)
  await playerPage.getByRole('textbox', { name: 'Your message' }).press('Enter')
  await expect(playerPage.getByText('I found nothing.')).toBeVisible({ timeout: 20_000 })
  const secretSent = JSON.stringify(await modelRequests(page.request))
  expect(secretSent).not.toContain(world.secretWord)
  expect(secretSent).not.toContain('ledger')

  // Delete the chat: asked first, then gone. On phones the list is its own screen.
  if (isMobile) await playerPage.getByRole('button', { name: 'All conversations' }).click()
  await playerPage
    .getByRole('button', { name: /^Delete chat:/ })
    .first()
    .click()
  await expect(playerPage.getByRole('dialog', { name: 'Delete this chat?' })).toBeVisible()
  await expectAccessible(playerPage)
  await playerPage.getByRole('dialog').getByRole('button', { name: 'Delete chat' }).click()
  await expect(playerPage.getByRole('dialog')).toHaveCount(0)
  await expect(playerPage.getByText('No chats yet.')).toBeVisible()
  const gone = await player.context.request.get(`/api/v1/chat/conversations/${id}`)
  expect(gone.status()).toBe(404)
  await player.context.close()
})

test('a second asker waits in line and sees it', async ({ page, browser, isMobile }, testInfo) => {
  test.setTimeout(120_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const world = await buildWorld(page.request, origin, run)
  const player = await invitePlayer(page.request, browser, testInfo, origin, `waiter-${run}`, `Waiter ${run}`)
  await waitForSearch(player.context.request, world.visibleToken, world.visible.title)

  // The DM holds the one model slot with a slow answer.
  await openAssistantFromNav(page, isMobile)
  await startChat(page, isMobile)
  await ask(page, 'slow')
  await expect(page.getByRole('status').filter({ hasText: 'Thinking' })).toBeVisible()

  const playerPage = await player.context.newPage()
  await openAssistantFromNav(playerPage, isMobile)
  await startChat(playerPage, isMobile)
  await ask(playerPage, `${world.visibleToken}: who runs it?`)
  // A player is told only that they wait, never their place in line (it would show who else is
  // using the assistant).
  await expect(
    playerPage.getByRole('status').filter({ hasText: /^Waiting for the assistant\.$/ }),
  ).toBeVisible()
  await expectAccessible(playerPage)

  // Both finish, in turn.
  await expect(page.getByText('That took a while.')).toBeVisible({ timeout: 30_000 })
  await expect(playerPage.getByText(`Here is what the wiki says about ${world.visible.title}.`)).toBeVisible({
    timeout: 30_000,
  })
  await player.context.close()
})

test('a DM viewing as a player chats as that player, in a chat list of its own', async ({
  page,
  browser,
  isMobile,
}, testInfo) => {
  test.setTimeout(120_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const world = await buildWorld(page.request, origin, run)
  const player = await invitePlayer(page.request, browser, testInfo, origin, `seen-${run}`, `Seen ${run}`)
  await waitForSearch(player.context.request, world.visibleToken, world.visible.title)
  const playerId = ((await (await player.context.request.get('/api/v1/auth/me')).json()) as { id: string }).id

  // The DM's own chat first, so the view-as list can be seen to be separate.
  await openAssistantFromNav(page, isMobile)
  await startChat(page, isMobile)
  await ask(page, `${world.visibleToken}: who runs it?`)
  await expect(page.getByText(`Here is what the wiki says about ${world.visible.title}.`)).toBeVisible({
    timeout: 20_000,
  })
  const ownChat = chatId(page)

  await page.addInitScript((id) => sessionStorage.setItem('loreforge.viewAs', id), playerId)
  await forgetModelRequests(page.request)
  await openAssistantFromNav(page, isMobile)
  await expect(page.getByText('No chats yet.')).toBeVisible()
  await expect(page.getByText(/Chats are separate for each view/)).toBeVisible()
  await startChat(page, isMobile)
  await ask(page, `${world.secretToken}: what is in it?`)
  await expect(page.getByText('I found nothing.')).toBeVisible({ timeout: 20_000 })
  expect(JSON.stringify(await modelRequests(page.request))).not.toContain(world.secretWord)

  // The DM's own chat is not reachable from the player's view.
  await page.goto(`/assistant?c=${ownChat}`)
  await expect(page.getByText('That chat is not available.')).toBeVisible()
  await player.context.close()
})

test('a model failure shows as an error and the chat can go on', async ({ page, isMobile }) => {
  await openAssistantFromNav(page, isMobile)
  await startChat(page, isMobile)
  await ask(page, 'broken')
  await expect(page.getByRole('alert')).toContainText('The assistant couldn’t answer. Try again.', {
    timeout: 20_000,
  })
  await expect(page.getByRole('textbox', { name: 'Your message' })).toBeEnabled()
})
