import { expect, expectAccessible, PASSWORD, test, watchCsp } from './fixtures'

// SPEC §12 M2 done-criterion: the DM invites a player who then logs in.
test('the DM invites a player, who registers and signs in', async ({ page, browser, isMobile }, testInfo) => {
  const suffix = testInfo.project.name
  const displayName = `Mira ${suffix}`
  const username = `mira-${suffix}`

  // The DM creates an invite with a suggested display name.
  await page.goto('/admin/players')
  await expect(page.getByRole('heading', { level: 1, name: 'Players & invites' })).toBeVisible()
  await page.getByLabel('Suggested display name (optional)').fill(displayName)
  await page.getByRole('button', { name: 'Create invite link' }).click()
  const link = await page.getByLabel('Invite link').inputValue()
  expect(link).toMatch(/\/invite#token=[A-Za-z0-9_-]{43}$/)
  await expect(page.getByText(`For ${displayName}`)).toBeVisible()
  await expectAccessible(page)

  // The player opens the link in a fresh browser (no DM session) and registers.
  const player = await browser.newContext({
    ...testInfo.project.use,
    storageState: { cookies: [], origins: [] },
  })
  const playerPage = await player.newPage()
  const playerCsp = await watchCsp(playerPage)
  await playerPage.goto(link)
  await expect(playerPage.getByRole('heading', { level: 1, name: 'Join the campaign' })).toBeVisible()
  await expect(playerPage.getByLabel('Display name')).toHaveValue(displayName)
  await expectAccessible(playerPage)
  await playerPage.getByLabel('Username').fill(username)
  await playerPage.getByLabel('Password', { exact: true }).fill(PASSWORD)
  await playerPage.getByLabel('Repeat the password').fill(PASSWORD)
  await playerPage.getByRole('button', { name: 'Create account' }).click()
  await expect(playerPage.getByRole('heading', { level: 1, name: 'Welcome to Loreforge' })).toBeVisible()
  if (!isMobile) {
    // Players don't get the DM's account management.
    await expect(playerPage.getByRole('link', { name: 'Players & invites' })).toHaveCount(0)
  }

  // Sign out, then sign in again with the new credentials.
  await playerPage.getByRole('button', { name: `Account menu for ${displayName}` }).click()
  await playerPage.getByRole('menuitem', { name: 'Sign out' }).click()
  await expect(playerPage.getByRole('heading', { level: 1, name: 'Sign in' })).toBeVisible()
  await expectAccessible(playerPage)
  await playerPage.getByLabel('Username').fill(username)
  await playerPage.getByLabel('Password').fill(PASSWORD)
  await playerPage.getByRole('button', { name: 'Sign in' }).click()
  await expect(playerPage.getByRole('heading', { level: 1, name: 'Welcome to Loreforge' })).toBeVisible()

  // The used invite is gone from the DM's list; the new account is listed.
  await page.reload()
  await expect(page.getByText(`For ${displayName}`)).toHaveCount(0)
  await expect(page.getByText(username, { exact: true })).toBeVisible()

  expect(await playerCsp(), 'Content-Security-Policy violations (player)').toEqual([])
  await player.close()
})

test('a wrong password shows a helpful error', async ({ browser }, testInfo) => {
  const visitor = await browser.newContext({
    ...testInfo.project.use,
    storageState: { cookies: [], origins: [] },
  })
  const page = await visitor.newPage()
  await page.goto('/')
  await expect(page).toHaveURL(/\/login/)
  await page.getByLabel('Username').fill('gamemaster')
  await page.getByLabel('Password').fill('not the password')
  await page.getByRole('button', { name: 'Sign in' }).click()
  await expect(page.getByRole('alert')).toContainText("That username and password don't match")
  await expectAccessible(page)
  await visitor.close()
})
