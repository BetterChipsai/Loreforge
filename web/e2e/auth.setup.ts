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

setup('first-run setup creates the first DM account', async ({ page, browser, baseURL }) => {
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

  // The DM's recovery key is shown once, before the app opens (ADR-157).
  await expect(page.getByRole('heading', { level: 1, name: 'Save your recovery key' })).toBeVisible()
  await expectAccessible(page)
  const recoveryKey = await page.getByRole('textbox', { name: 'Recovery key', exact: true }).inputValue()
  expect(recoveryKey).toMatch(/^([0-9A-Z]{5}-){5}[0-9A-Z]{5}$/)
  const proceed = page.getByRole('button', { name: 'Continue' })
  await expect(proceed).toBeDisabled()
  await page.getByLabel('I saved my recovery key').check()
  await proceed.click()
  await expect(page.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeVisible()

  // Forgot the password: the key sets a new one from the sign-in page, on another device. Setting
  // the same password keeps the later tests' sign-ins working; the key is replaced, and the
  // session above ends, so the DM's saved state comes from this device.
  const device = await browser.newContext({ baseURL })
  const other = await device.newPage()
  await other.goto('/login')
  await other.getByRole('link', { name: 'Forgot your password?' }).click()
  await expect(other.getByRole('heading', { level: 1, name: 'Forgot your password?' })).toBeVisible()
  await expectAccessible(other)
  await other.getByLabel('Username').fill('gamemaster')
  await other
    .getByRole('textbox', { name: 'Recovery key', exact: true })
    .fill(recoveryKey.toLowerCase().replaceAll('-', ' '))
  await other.getByLabel('Password', { exact: true }).fill(PASSWORD)
  await other.getByLabel('Repeat the password').fill(PASSWORD)
  await other.getByRole('button', { name: 'Set new password' }).click()
  await expect(other.getByRole('heading', { level: 1, name: 'Save your new recovery key' })).toBeVisible()
  expect(await other.getByRole('textbox', { name: 'Recovery key', exact: true }).inputValue()).not.toBe(
    recoveryKey,
  )
  await other.getByLabel('I saved my recovery key').check()
  await other.getByRole('button', { name: 'Continue' }).click()
  await expect(other.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeVisible()

  mkdirSync(dirname(dmState), { recursive: true })
  await device.storageState({ path: dmState })
  await device.close()
})
