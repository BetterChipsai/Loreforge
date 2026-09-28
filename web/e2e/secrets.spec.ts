import type { APIRequestContext, Browser, BrowserContext, TestInfo } from '@playwright/test'

import { expect, expectAccessible, PASSWORD, test, watchCsp } from './fixtures'

interface Player {
  context: BrowserContext
  name: string
}

/** A player who joined by invite (the invite screens have their own test). */
async function invitePlayer(
  api: APIRequestContext,
  browser: Browser,
  testInfo: TestInfo,
  origin: string,
  username: string,
  name: string,
): Promise<Player> {
  const invite = (await (
    await api.post('/api/v1/invites', { data: {}, headers: { Origin: origin } })
  ).json()) as {
    url: string
  }
  const token = invite.url.split('#token=')[1]
  const context = await browser.newContext({
    ...testInfo.project.use,
    storageState: { cookies: [], origins: [] },
  })
  const accepted = await context.request.post('/api/v1/invites/accept', {
    data: { token, username, displayName: name, password: PASSWORD },
    headers: { Origin: origin },
  })
  expect(accepted.ok(), await accepted.text()).toBe(true)
  return { context, name }
}

// SPEC §12 M3 done-criterion: the DM writes a page with a secret block for player A; A sees it,
// B doesn't, and none of B's API responses contain it; a mention of a hidden page renders as
// plain text for B; the hidden page itself is a 404 for B.
test('a secret block reaches only the player it is for', async ({ page, browser }, testInfo) => {
  test.setTimeout(90_000)
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const headers = { Origin: origin }
  const api = page.request
  const secretText = `The innkeeper is a spy zq${run}`

  const mira = await invitePlayer(api, browser, testInfo, origin, `mira-${run}`, `Mira ${run}`)
  const tobin = await invitePlayer(api, browser, testInfo, origin, `tobin-${run}`, `Tobin ${run}`)
  const universe = (await (
    await api.post('/api/v1/universes', {
      data: { name: `Aldermoor ${run}`, audience: { kind: 'allPlayers' } },
      headers,
    })
  ).json()) as { id: string }
  const hidden = (await (
    await api.post('/api/v1/pages', { data: { universeId: universe.id, title: `Pale King ${run}` }, headers })
  ).json()) as { id: string }

  // The DM writes the page in the editor.
  await page.goto(`/u/${universe.id}`)
  await page.getByRole('main').getByRole('button', { name: 'New page' }).click()
  await page.getByRole('dialog').getByLabel('Title').fill(`Gilded Goose ${run}`)
  await page.getByRole('button', { name: 'Create page' }).click()
  const body = page.getByRole('textbox', { name: 'Text' })
  await expect(body).toBeVisible()
  await expectAccessible(page)
  await body.click()
  await page.keyboard.type('The inn is warm. Ask ')
  await page.keyboard.type('@Pale')
  await page
    .getByRole('listbox', { name: 'Link a page' })
    .getByRole('option', { name: `Pale King ${run}` })
    .click()
  await page.keyboard.press('Enter')
  await page.keyboard.type(secretText)
  await page.getByRole('button', { name: 'Make secret…' }).click()
  await page.getByRole('button', { name: 'Who sees this' }).click()
  const blockAudience = page.getByRole('group', { name: 'Who can see this block' })
  await blockAudience.getByLabel('Specific players').check()
  await blockAudience.getByLabel(mira.name).check()
  await page.keyboard.press('Escape')
  await page.getByRole('group', { name: 'Who can see this page' }).getByLabel('All players').check()
  await expect(page.getByRole('status').filter({ hasText: /^Saved$/ })).toBeVisible({ timeout: 10_000 })
  await page.getByRole('button', { name: 'Done' }).click()

  // The DM sees the block sealed, with its audience.
  await expect(page.getByRole('heading', { level: 1, name: `Gilded Goose ${run}` })).toBeVisible()
  await expect(page.getByRole('main').getByText(`Visible to ${mira.name}`).first()).toBeVisible()
  await expectAccessible(page)
  const pageUrl = page.url()

  // Mira sees the secret, as ordinary text.
  const miraPage = await mira.context.newPage()
  const miraCsp = await watchCsp(miraPage)
  await miraPage.goto(pageUrl)
  await expect(miraPage.getByText(secretText)).toBeVisible()
  await expect(miraPage.getByText(`Visible to`)).toHaveCount(0)

  // Tobin doesn't, and no response he receives contains it.
  const tobinPage = await tobin.context.newPage()
  const tobinCsp = await watchCsp(tobinPage)
  const bodies: Promise<string>[] = []
  tobinPage.on('response', (response) => {
    if (response.url().includes('/api/')) bodies.push(response.text().catch(() => ''))
  })
  await tobinPage.goto(pageUrl)
  await expect(tobinPage.getByRole('heading', { level: 1, name: `Gilded Goose ${run}` })).toBeVisible()
  await expect(tobinPage.getByText('The inn is warm.')).toBeVisible()
  await expect(tobinPage.getByText(secretText)).toHaveCount(0)
  // The mention of the hidden page is plain text: no link.
  await expect(tobinPage.getByText(`Pale King ${run}`)).toBeVisible()
  await expect(tobinPage.getByRole('link', { name: `Pale King ${run}` })).toHaveCount(0)
  await expectAccessible(tobinPage)

  // The hidden page itself is a 404 for Tobin.
  const direct = await tobin.context.request.get(`/api/v1/pages/${hidden.id}`)
  expect(direct.status()).toBe(404)
  await tobinPage.goto(`/p/${hidden.id}`)
  await expect(tobinPage.getByRole('heading', { level: 1, name: 'Page not found' })).toBeVisible()

  const everything = (await Promise.all(bodies)).join('\n')
  expect(everything).not.toContain(`zq${run}`)
  expect(everything).not.toContain(hidden.id)

  expect(await miraCsp(), 'Content-Security-Policy violations (Mira)').toEqual([])
  expect(await tobinCsp(), 'Content-Security-Policy violations (Tobin)').toEqual([])
  await mira.context.close()
  await tobin.context.close()
})
