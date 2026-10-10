import { randomUUID } from 'node:crypto'

import { expect, test } from '../e2e/fixtures'
import { invitePlayer } from '../e2e/players'

// Sourcebooks is the DM's own: players never get it, and neither does a DM viewing as a player.

test('a player has no Sourcebooks: no link, a redirect, and 403 from the API', async ({
  page,
  browser,
  isMobile,
}, testInfo) => {
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const player = await invitePlayer(page.request, browser, testInfo, origin, `reader-${run}`, `Reader ${run}`)
  const playerPage = await player.context.newPage()

  await playerPage.goto('/')
  if (isMobile) await playerPage.getByRole('button', { name: 'Open navigation' }).click()
  await expect(playerPage.getByRole('link', { name: 'Home' }).first()).toBeVisible()
  await expect(playerPage.getByRole('link', { name: 'Sourcebooks' })).toHaveCount(0)

  await playerPage.goto('/sourcebooks')
  await expect(playerPage).toHaveURL(`${origin}/`)
  await expect(playerPage.getByRole('heading', { level: 1, name: 'Sourcebooks' })).toHaveCount(0)

  const status = await player.context.request.get('/api/v1/rag/status')
  expect(status.status()).toBe(403)
  expect(((await status.json()) as { error: { code: string } }).error.code).toBe('forbidden')
  const message = await player.context.request.post(`/api/v1/rag/conversations/${randomUUID()}/messages`, {
    data: { message: 'How does exhaustion work?' },
    headers: { Origin: origin },
  })
  expect(message.status()).toBe(403)
  await player.context.close()
})

test('viewing as a player shows the read-only notice instead of Sourcebooks', async ({
  page,
  browser,
  isMobile,
}, testInfo) => {
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const player = await invitePlayer(page.request, browser, testInfo, origin, `viewed-${run}`, `Viewed ${run}`)
  const me = (await (await player.context.request.get('/api/v1/auth/me')).json()) as { id: string }
  await player.context.close()

  await page.goto('/sourcebooks')
  await expect(page.getByRole('heading', { level: 1, name: 'Sourcebooks' })).toBeVisible()
  await page.getByRole('button', { name: 'View the wiki as a player' }).click()
  await page.getByRole('menuitem', { name: player.name }).click()
  await expect(page.getByRole('region', { name: 'Viewing as a player' })).toBeVisible()

  const main = page.getByRole('main')
  await expect(main.getByText(/You’re viewing the wiki as a player, which is read-only\./)).toBeVisible()
  await expect(page.getByRole('heading', { level: 1, name: 'Sourcebooks' })).toHaveCount(0)
  if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
  await expect(page.getByRole('link', { name: 'Sourcebooks' })).toHaveCount(0)
  if (isMobile) await page.keyboard.press('Escape')

  // The server agrees: the DM's requests as the player get nothing from the module.
  const asPlayer = await page.request.get('/api/v1/rag/status', { headers: { 'X-View-As': me.id } })
  expect(asPlayer.status()).toBe(403)

  await main.getByRole('button', { name: 'Back to my own view' }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Sourcebooks' })).toBeVisible()
})
