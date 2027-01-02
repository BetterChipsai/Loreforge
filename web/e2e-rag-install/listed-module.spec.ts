import type { Page } from '@playwright/test'

import { expect, expectAccessible, test } from '../e2e/fixtures'
import { invitePlayer } from '../e2e/players'

// Admin → Modules installs, updates and uninstalls a module the way the ones in a release's list
// come (ADR-163). One without a card of its own is in no release yet, so the server shows a
// development module (LOREFORGE_DEV_MODULE) that the fake manager (fake-modman.mjs) has on trial.

const KEY = 'test-module'
const moduleAt = (key: string) => `/api/v1/admin/modules/${key}`

/** Waits until no job runs, then leaves the module uninstalled, with nothing kept. */
async function restore(page: Page, origin: string, key: string) {
  const settled = async () => {
    const now = (await (await page.request.get(`${moduleAt(key)}/installer`)).json()) as {
      state?: string
      job?: { state: string }
    }
    return now.job?.state === 'running' ? 'running' : (now.state ?? 'none')
  }
  await expect.poll(settled, { timeout: 20_000 }).not.toBe('running')
  if ((await settled()) !== 'notInstalled') {
    await page.request.post(`${moduleAt(key)}/uninstall`, {
      data: { deleteLibrary: true, deleteModels: true },
      headers: { Origin: origin },
    })
    await expect.poll(settled, { timeout: 20_000 }).toBe('notInstalled')
  }
}

test('a DM installs, updates and uninstalls a module that comes with the releases', async ({
  page,
}, testInfo) => {
  test.setTimeout(90_000)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  try {
    await page.goto('/admin/modules')
    const card = page.getByRole('region', { name: KEY })
    const steps = card.getByRole('list', { name: 'Steps' })
    await expect(card.getByText('Not installed on this server.')).toBeVisible()
    await expect(card.getByText(/This module is on trial/)).toBeVisible()

    await card.getByRole('button', { name: 'Install', exact: true }).click()
    const install = page.getByRole('dialog', { name: `Install ${KEY}?` })
    await expect(install).toContainText('Version 1.0.0.')
    await expect(install).toContainText('Needs about 3 GB of disk space; 120 GB is free.')
    await expectAccessible(page)
    await install.getByRole('button', { name: 'Install', exact: true }).click()
    await expect(install).toBeHidden()
    await expect(steps.getByRole('listitem').filter({ hasText: 'Download the module' })).toContainText('50%')
    await expect(card.getByText('Version 1.0.0 is installed. Version 1.1.0 is available.')).toBeVisible({
      timeout: 15_000,
    })
    await expectAccessible(page)

    await card.getByRole('button', { name: 'Update module' }).click()
    const update = page.getByRole('dialog', { name: `Update ${KEY}?` })
    await expect(update).toContainText('Version 1.1.0.')
    await update.getByRole('button', { name: 'Update', exact: true }).click()
    await expect(update).toBeHidden()
    await expect(card.getByText(/^Updating the module\./)).toBeVisible()
    await expect(card.getByText('Version 1.1.0 is installed.')).toBeVisible({ timeout: 15_000 })
    await expect(card.getByRole('button', { name: 'Update module' })).toHaveCount(0)

    await card.getByRole('button', { name: 'Uninstall' }).click()
    const remove = page.getByRole('dialog', { name: `Uninstall ${KEY}?` })
    await expect(remove.getByRole('checkbox', { name: /Also delete the module’s data/ })).not.toBeChecked()
    await expectAccessible(page)
    await remove.getByRole('button', { name: 'Uninstall' }).click()
    await expect(remove).toBeHidden()
    await expect(steps).toContainText('Stop and remove the module')
    await expect(card.getByText('Not installed on this server.')).toBeVisible({ timeout: 15_000 })

    // What was left is said before the next install.
    await card.getByRole('button', { name: 'Install', exact: true }).click()
    await expect(install).toContainText('The module’s data already on this server is kept.')
  } finally {
    await restore(page, origin, KEY)
  }
})

test('players and visitors who are not signed in get nothing of the modules', async ({
  page,
  browser,
}, testInfo) => {
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const baseURL = String(testInfo.project.use.baseURL)
  const origin = new URL(baseURL).origin
  const player = await invitePlayer(
    page.request,
    browser,
    testInfo,
    origin,
    `modules-${run}`,
    `Modules ${run}`,
  )
  const visitor = await browser.newContext({ baseURL, storageState: { cookies: [], origins: [] } })
  try {
    for (const [who, status] of [
      [player.context, 403],
      [visitor, 401],
    ] as const) {
      for (const path of ['/api/v1/admin/modules', `${moduleAt(KEY)}/installer`]) {
        const response = await who.request.get(path)
        expect(response.status(), path).toBe(status)
        expect(await response.text()).not.toContain(KEY)
      }
      const install = await who.request.post(`${moduleAt(KEY)}/install`, { headers: { Origin: origin } })
      expect(install.status()).toBe(status)
    }
  } finally {
    await player.context.close()
    await visitor.close()
  }
})

test('a DM installs speech to text on its own card, and Transcripts appears', async ({
  page,
  isMobile,
}, testInfo) => {
  test.setTimeout(60_000)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const transcripts = page.getByRole('link', { name: 'Transcripts', exact: true })
  try {
    await page.goto('/admin/modules')
    const card = page.getByRole('region', { name: 'Speech to text' })
    await expect(card.getByText('Not installed on this server.')).toBeVisible()
    await card.getByRole('button', { name: 'Install', exact: true }).click()
    const install = page.getByRole('dialog', { name: 'Install Speech to text?' })
    await expect(install).toContainText('Needs about 11 GB of disk space; 120 GB is free.')
    await expect(install).toContainText('This server has no graphics card that the module can use.')
    await expectAccessible(page)
    await install.getByRole('button', { name: 'Install', exact: true }).click()
    await expect(card.getByText('Version 1.0.0 is installed.')).toBeVisible({ timeout: 15_000 })

    // The manager is a fake, so no service answers: the page says so and offers no upload.
    await card.getByRole('link', { name: 'Open transcripts' }).click()
    await expect(page.getByRole('heading', { level: 1, name: 'Transcripts' })).toBeVisible()
    await expect(page.getByText(/^Speech to text isn’t answering right now/)).toBeVisible()
    if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
    await expect(transcripts).toBeVisible()
  } finally {
    await restore(page, origin, 'speech-to-text')
  }
  await page.goto('/')
  if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
  await expect(page.getByRole('link', { name: 'Modules' })).toBeVisible()
  await expect(transcripts).toHaveCount(0)
})
