import { existsSync, mkdirSync, readFileSync } from 'node:fs'
import { dirname } from 'node:path'

import { dmState } from '../playwright.config'
import { expect, expectAccessible, PASSWORD, test as setup } from './fixtures'

/** Reads the one-time setup link the server prints on first start (SPEC §3). */
function setupUrlFromLog(): string | undefined {
  const log = process.env.LOREFORGE_E2E_LOG
  if (!log || !existsSync(log)) return undefined
  return /(https?:\/\/\S+\/setup#token=[A-Za-z0-9_-]+)/.exec(readFileSync(log, 'utf8'))?.[1]
}

setup('first-run setup creates the first DM account', async ({ page }) => {
  await expect.poll(setupUrlFromLog, { timeout: 15_000 }).toBeTruthy()
  const url = setupUrlFromLog() ?? ''

  // Without the link, the app sends visitors to setup but can't create an account.
  await page.goto('/')
  await expect(page).toHaveURL(/\/setup$/)
  await expect(page.getByText('Open the setup link printed in the server log')).toBeVisible()

  await page.goto(url)
  await expect(page.getByRole('heading', { level: 1, name: 'Set up Loreforge' })).toBeVisible()
  // The token is removed from the address bar once read.
  await expect(page).toHaveURL(/\/setup$/)
  await expectAccessible(page)

  await page.getByLabel('Username').fill('gamemaster')
  await page.getByLabel('Display name').fill('The Game Master')
  await page.getByLabel('Password', { exact: true }).fill(PASSWORD)
  await page.getByLabel('Repeat the password').fill(PASSWORD)
  await page.getByRole('button', { name: 'Create DM account' }).click()

  await expect(page.getByRole('heading', { level: 1, name: 'Welcome to Loreforge' })).toBeVisible()
  mkdirSync(dirname(dmState), { recursive: true })
  await page.context().storageState({ path: dmState })
})
