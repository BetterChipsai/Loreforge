import { expect, expectAccessible, test } from '../e2e/fixtures'
import { invitePlayer } from '../e2e/players'
import {
  ask,
  buildWorld,
  confirmCard,
  expectNoHorizontalScroll,
  forgetModelRequests,
  modelRequests,
  openAssistantFromNav,
  pageAudience,
  startChat,
  waitForSearch,
} from './helpers'

// ADR-150: in the DM's own view the assistant can change the wiki, but nothing it does changes
// what players see until the DM clicks Confirm on the card in the chat.

const runOf = (project: string) => `${project}${Date.now().toString(36)}`

test('the DM asks to reveal a page: players see nothing until Confirm is clicked', async ({
  page,
  browser,
  isMobile,
}, testInfo) => {
  test.setTimeout(150_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const world = await buildWorld(page.request, origin, run)
  const player = await invitePlayer(page.request, browser, testInfo, origin, `reveal-${run}`, `Reveal ${run}`)
  const secretUrl = `/api/v1/pages/${world.secret.id}`

  await openAssistantFromNav(page, isMobile)
  await startChat(page, isMobile)
  await forgetModelRequests(page.request)
  await ask(page, `reveal ${world.secretToken}`)

  const card = confirmCard(page)
  await expect(card).toBeVisible({ timeout: 30_000 })
  await expect(card).toContainText(world.secret.title)
  await expect(page.getByText('Waiting for your confirmation.', { exact: true })).toBeVisible()
  await expectAccessible(page)
  await expectNoHorizontalScroll(page)

  // The card is all there is so far: the player gets a 404 and the search finds nothing.
  expect((await player.context.request.get(secretUrl)).status()).toBe(404)
  expect(await pageAudience(page.request, world.secret.id)).toBe('dm')
  const found = await player.context.request.get(`/api/v1/search?q=${world.secretToken}&mode=full`)
  expect(await found.text()).not.toContain(world.secret.title)

  // The model was told the change waits, and the DM's prompt and tools were used.
  const sent = await modelRequests(page.request)
  const names = sent.flatMap((request) => (request.tools ?? []).map((tool) => tool.function?.name))
  expect(names).toContain('set_audience')

  await card.getByRole('button', { name: 'Confirm' }).click()
  await expect(confirmCard(page)).toHaveCount(0)
  await expect(page.getByText(/Confirmed\./)).toBeVisible()
  await expect(page.getByRole('textbox', { name: 'Your message' })).toBeFocused()
  await expect
    .poll(async () => (await player.context.request.get(secretUrl)).status(), { timeout: 20_000 })
    .toBe(200)
  expect(await pageAudience(page.request, world.secret.id)).toBe('allPlayers')
  await waitForSearch(player.context.request, world.secretToken, world.secret.title)

  // The next question carries the wiki's note to the model, not the change's arguments.
  await forgetModelRequests(page.request)
  await ask(page, 'hello there')
  await expect(page.getByText('I found nothing.')).toBeVisible({ timeout: 20_000 })
  const next = (await modelRequests(page.request)).map((request) => request.messages)
  const said = JSON.stringify(next)
  expect(said).toContain('[Wiki notice] The DM confirmed the change')
  // The first request of that turn holds the history: the note, no arguments, no tool output.
  const history = (next[0] ?? []).map((message) => message.content).join('\n')
  expect(history).not.toContain('allPlayers')
  expect(history).not.toContain('Version:')

  // A reload keeps the outcome line, and no button comes back.
  await page.reload()
  await expect(page.getByText(/Confirmed\./)).toBeVisible()
  await expect(page.getByRole('button', { name: 'Confirm' })).toHaveCount(0)
  await expectAccessible(page)
  await player.context.close()
})

test('Decline leaves the page hidden', async ({ page, browser, isMobile }, testInfo) => {
  test.setTimeout(120_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const world = await buildWorld(page.request, origin, run)
  const player = await invitePlayer(
    page.request,
    browser,
    testInfo,
    origin,
    `decline-${run}`,
    `Decline ${run}`,
  )

  await openAssistantFromNav(page, isMobile)
  await startChat(page, isMobile)
  await ask(page, `reveal ${world.secretToken}`)
  await confirmCard(page).getByRole('button', { name: 'Decline' }).click({ timeout: 30_000 })
  await expect(page.getByText(/Declined\./)).toBeVisible()
  expect(await pageAudience(page.request, world.secret.id)).toBe('dm')
  expect((await player.context.request.get(`/api/v1/pages/${world.secret.id}`)).status()).toBe(404)
  await player.context.close()
})

test('the DM asks to fix text on a page players can see: the old text stays until Confirm', async ({
  page,
  browser,
  isMobile,
}, testInfo) => {
  test.setTimeout(150_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const world = await buildWorld(page.request, origin, run)
  const player = await invitePlayer(page.request, browser, testInfo, origin, `edit-${run}`, `Edit ${run}`)
  const url = `/api/v1/pages/${world.visible.id}`
  const summaryOf = async () =>
    ((await (await player.context.request.get(url)).json()) as { summary?: string }).summary ?? ''

  expect(await summaryOf()).not.toContain('Edited by the assistant.')
  await openAssistantFromNav(page, isMobile)
  await startChat(page, isMobile)
  await ask(page, `edit ${world.visibleToken}`)

  // The page is live, so the edit is a card and the player still reads the old text.
  const card = confirmCard(page)
  await expect(card).toBeVisible({ timeout: 30_000 })
  await expect(card).toContainText(world.visible.title)
  expect(await summaryOf()).not.toContain('Edited by the assistant.')

  await card.getByRole('button', { name: 'Confirm' }).click()
  await expect(page.getByText(/Confirmed\./)).toBeVisible()
  await expect.poll(summaryOf, { timeout: 20_000 }).toContain('Edited by the assistant.')
  await player.context.close()
})

test('sending a new message expires the card, and a late Confirm is refused', async ({
  page,
  isMobile,
}, testInfo) => {
  test.setTimeout(120_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const world = await buildWorld(page.request, origin, run)

  await openAssistantFromNav(page, isMobile)
  await startChat(page, isMobile)
  await ask(page, `reveal ${world.secretToken}`)
  await expect(confirmCard(page)).toBeVisible({ timeout: 30_000 })
  const conversation = new URL(page.url()).searchParams.get('c') ?? ''
  const stored = (await (await page.request.get(`/api/v1/chat/conversations/${conversation}`)).json()) as {
    messages: Array<{ id: string; role: string }>
  }
  const action = stored.messages.find((message) => message.role === 'action')?.id ?? ''
  expect(action).not.toBe('')

  await ask(page, 'hello there')
  await expect(page.getByText('I found nothing.')).toBeVisible({ timeout: 20_000 })
  await expect(page.getByText(/Replaced by a newer message\./)).toBeVisible()
  await expect(page.getByRole('button', { name: 'Confirm' })).toHaveCount(0)

  const late = await page.request.post(
    `/api/v1/chat/conversations/${conversation}/actions/${action}/confirm`,
    { headers: { Origin: origin } },
  )
  expect(late.status()).toBe(409)
  expect(await pageAudience(page.request, world.secret.id)).toBe('dm')
})

test('the DM chat creates a page at once, and it starts hidden from players', async ({
  page,
  browser,
  isMobile,
}, testInfo) => {
  test.setTimeout(120_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const world = await buildWorld(page.request, origin, run)
  const player = await invitePlayer(page.request, browser, testInfo, origin, `maker-${run}`, `Maker ${run}`)
  const title = `Lighthouse${run}`

  await openAssistantFromNav(page, isMobile)
  await startChat(page, isMobile)
  await ask(page, `make ${title} in ${world.universeId}`)
  await expect(page.getByText(`Created ${title}.`)).toBeVisible({ timeout: 30_000 })
  await expect(page.getByText(`Created the page: ${title}`)).toBeVisible()
  await expect(confirmCard(page)).toHaveCount(0)

  const search = await page.request.get(`/api/v1/search?q=${title}&mode=full`)
  expect(await search.text()).toContain(title)
  const playerSearch = await player.context.request.get(`/api/v1/search?q=${title}&mode=full`)
  expect(await playerSearch.text()).not.toContain(title)

  // The page's revision is attributed to the assistant.
  const found = JSON.stringify(await search.json())
  const id = new RegExp(`"id":"([0-9a-f-]{36})"[^{}]*"title":"${title}"`).exec(found)?.[1] ?? ''
  expect(id).not.toBe('')
  const revisions = await page.request.get(`/api/v1/pages/${id}/revisions`)
  expect(await revisions.text()).toContain('"viaTokenName":"Assistant"')
  await player.context.close()
})

test('a player chat is never offered a write tool or the DM prompt', async ({
  page,
  browser,
  isMobile,
}, testInfo) => {
  test.setTimeout(120_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const world = await buildWorld(page.request, origin, run)
  const player = await invitePlayer(page.request, browser, testInfo, origin, `plain-${run}`, `Plain ${run}`)
  await waitForSearch(player.context.request, world.visibleToken, world.visible.title)
  await forgetModelRequests(page.request)

  const playerPage = await player.context.newPage()
  await openAssistantFromNav(playerPage, isMobile)
  await startChat(playerPage, isMobile)
  await expect(playerPage.getByText(/Anything players would see needs your confirmation/)).toHaveCount(0)
  await ask(playerPage, `reveal ${world.secretToken}`)
  await expect(playerPage.getByText('I found nothing.')).toBeVisible({ timeout: 20_000 })

  const sent = await modelRequests(page.request)
  expect(sent.length).toBeGreaterThan(0)
  const writes = ['create_page', 'update_page', 'set_audience', 'trash_page', 'set_tags', 'create_pin']
  for (const request of sent) {
    const names = (request.tools ?? []).map((tool) => tool.function?.name ?? '')
    expect(names.length).toBeGreaterThan(0)
    for (const name of writes) expect(names).not.toContain(name)
    expect(request.messages[0]?.content).not.toContain('confirmation')
  }
  await expect(confirmCard(playerPage)).toHaveCount(0)
  await player.context.close()
})
