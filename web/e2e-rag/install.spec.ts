import type { Page } from '@playwright/test'

import { expect, test } from '../e2e/fixtures'

// Admin → Modules installs and uninstalls Sourcebooks with the module manager (ADR-153), here a fake
// (e2e-rag/fake-modman.mjs) that adopts the suite's hand-made setup and runs each job in seconds.

const MODULE = '/api/v1/admin/modules/sourcebooks'

/** Waits until no install or uninstall runs, then leaves the module installed and on. */
async function restore(page: Page, origin: string) {
  const working = async () => {
    const module = (await (await page.request.get(MODULE)).json()) as {
      installer?: { state?: string; job?: { state: string } }
    }
    return module.installer?.job?.state === 'running' ? 'running' : (module.installer?.state ?? 'none')
  }
  await expect.poll(working, { timeout: 20_000 }).not.toBe('running')
  if ((await working()) === 'notInstalled') {
    await page.request.post(`${MODULE}/install`, { headers: { Origin: origin } })
    await expect.poll(working, { timeout: 20_000 }).toBe('installed')
    await page.request.get(MODULE)
  }
  await page.request.put(MODULE, { data: { enabled: true }, headers: { Origin: origin } })
}

test('a DM uninstalls Sourcebooks and installs it again', async ({ page }, testInfo) => {
  test.setTimeout(60_000)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  try {
    await page.goto('/admin/modules')
    const card = page.getByRole('region', { name: 'Sourcebooks' })
    const toggle = card.getByRole('switch', { name: 'Use Sourcebooks' })
    await expect(card.getByText('Installed.')).toBeVisible()
    await expect(toggle).toHaveAttribute('aria-checked', 'true')

    // Uninstall, keeping the library.
    await card.getByRole('button', { name: 'Uninstall' }).click()
    const remove = page.getByRole('dialog', { name: 'Uninstall Sourcebooks?' })
    await expect(remove.getByRole('checkbox', { name: /Also delete the library/ })).not.toBeChecked()
    await remove.getByRole('button', { name: 'Uninstall' }).click()
    await expect(remove).toBeHidden()
    await expect(card.getByRole('list', { name: 'Steps' })).toContainText('Stop and remove the service')
    await expect(toggle).toHaveAttribute('aria-checked', 'false')
    await expect(card.getByText('Not installed on this server.')).toBeVisible({ timeout: 15_000 })
    await expect(toggle).toHaveAttribute('aria-checked', 'false')
    expect((await page.request.get('/api/v1/rag/status')).status()).toBe(404)

    // Install: the check first, then the steps, then on.
    await card.getByRole('button', { name: 'Install Sourcebooks' }).click()
    const install = page.getByRole('dialog', { name: 'Install Sourcebooks?' })
    await expect(install).toContainText('Needs about 40 GB of disk space; 120 GB is free.')
    await expect(install).toContainText('The library already on this server is kept as it is.')
    await install.getByRole('button', { name: 'Install' }).click()
    await expect(install).toBeHidden()
    await expect(card.getByRole('list', { name: 'Steps' })).toContainText('Download the language model')
    await expect(card.getByText('Installed.')).toBeVisible({ timeout: 15_000 })
    await expect(toggle).toHaveAttribute('aria-checked', 'true')
    expect((await page.request.get('/api/v1/rag/status')).status()).toBe(200)
  } finally {
    // The other specs share this server: leave the module installed and on whatever happened above.
    await restore(page, origin)
  }
})
