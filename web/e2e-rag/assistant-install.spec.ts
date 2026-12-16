import type { Page } from '@playwright/test'

import { expect, expectAccessible, test } from '../e2e/fixtures'

// Admin → Modules installs and uninstalls the Assistant's model server with the module manager
// (ADR-155), here a fake (e2e-rag/fake-modman.mjs) that shares its model server with Sourcebooks and
// runs each job in seconds. Whatever happens, the Assistant is uninstalled again: the other specs of
// this suite use the Sourcebooks page's Ask tab, which exists only while the Assistant is not set up.

const ASSISTANT = '/api/v1/admin/modules/assistant'

interface InstallerState {
  state?: string
  job?: { state: string }
}

async function installer(page: Page): Promise<InstallerState> {
  return (await (await page.request.get(`${ASSISTANT}/installer`)).json()) as InstallerState
}

/** Waits until no job runs, then leaves the Assistant uninstalled. */
async function restore(page: Page, origin: string) {
  const settled = async () => {
    const now = await installer(page)
    return now.job?.state === 'running' ? 'running' : (now.state ?? 'none')
  }
  await expect.poll(settled, { timeout: 20_000 }).not.toBe('running')
  if ((await settled()) !== 'notInstalled') {
    await page.request.post(`${ASSISTANT}/uninstall`, {
      data: { deleteModels: false },
      headers: { Origin: origin },
    })
    await expect.poll(settled, { timeout: 20_000 }).toBe('notInstalled')
    await installer(page)
  }
}

/** Whether the chat can be asked now, as the server tells everyone. */
async function available(page: Page): Promise<boolean> {
  const status = (await (await page.request.get('/api/v1/chat/status')).json()) as { available: boolean }
  return status.available
}

test('a DM installs the Assistant’s model server, which Sourcebooks shares, and uninstalls it again', async ({
  page,
}, testInfo) => {
  test.setTimeout(90_000)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  try {
    await page.goto('/admin/modules')
    const card = page.getByRole('region', { name: 'Assistant', exact: true })
    const toggle = card.getByRole('switch', { name: 'Use the Assistant' })
    await expect(card.getByText('Not installed on this server.')).toBeVisible()
    await expect(card.getByText('No model server is set up.')).toBeVisible()
    await expect(toggle).toHaveAttribute('aria-checked', 'false')
    await expect(toggle).toBeDisabled()
    // Sourcebooks' own card is untouched, and shows the shared server once the Assistant uses it.
    await expect(page.getByRole('region', { name: 'Sourcebooks' }).getByText('Installed.')).toBeVisible()
    // With no model the Ask tab is how Sourcebooks answers questions.
    expect(await available(page)).toBe(false)

    // The check first: space, the CPU warning, and the model server that is there already.
    await card.getByRole('button', { name: 'Install the model server' }).click()
    const install = page.getByRole('dialog', { name: 'Install the Assistant’s model server?' })
    await expect(install).toContainText('Needs about 28 GB of disk space; 120 GB is free.')
    await expect(install).toContainText('A model server that runs on this server already is used as it is')
    await expect(install).toContainText('chat answers can take minutes')
    await expectAccessible(page)
    await install.getByRole('button', { name: 'Install' }).click()
    await expect(install).toBeHidden()

    // The steps, with the download's percent and the skipped build's note.
    const steps = card.getByRole('list', { name: 'Steps' })
    const download = steps.getByRole('listitem').filter({ hasText: 'Download the language model' })
    await expect(download).toContainText('50%')
    await expect(steps).toContainText('not needed', { timeout: 15_000 })
    await expect(card.getByText('Installed.')).toBeVisible({ timeout: 15_000 })

    // Done: the Assistant is on, available, and says who shares the server.
    await expect(toggle).toHaveAttribute('aria-checked', 'true')
    await expect(card.getByText(/The model server is shared with Sourcebooks/)).toBeVisible()
    await expect.poll(async () => await available(page)).toBe(true)
    await expect(card.getByText(/The module manager installed the model server at/)).toBeVisible()
    await expectAccessible(page)

    // Sourcebooks now points to the Assistant instead of its own Ask tab.
    await page.goto('/sourcebooks')
    await expect(page.getByRole('link', { name: 'Open the Assistant' })).toBeVisible()
    await expect(page.getByRole('tab', { name: 'Ask' })).toHaveCount(0)

    // Uninstall: Sourcebooks still uses the model server, so its models can't be deleted here.
    await page.goto('/admin/modules')
    await card.getByRole('button', { name: 'Uninstall' }).click()
    const remove = page.getByRole('dialog', { name: 'Uninstall the Assistant’s model server?' })
    await expect(remove.getByRole('checkbox', { name: /Also delete the downloaded models/ })).toBeDisabled()
    await expect(remove).toContainText('Sourcebooks still uses the model server')
    await remove.getByRole('button', { name: 'Uninstall' }).click()
    await expect(remove).toBeHidden()
    await expect(steps).toContainText('Stop and remove the service')
    await expect(steps).toContainText('kept, another module uses it', { timeout: 15_000 })
    await expect(card.getByText('Not installed on this server.')).toBeVisible({ timeout: 15_000 })
    await expect(toggle).toHaveAttribute('aria-checked', 'false')
    await expect(page.getByRole('region', { name: 'Sourcebooks' }).getByText('Installed.')).toBeVisible()
    await expect.poll(async () => await available(page)).toBe(false)

    await page.goto('/sourcebooks')
    await expect(page.getByRole('tab', { name: 'Ask' })).toBeVisible()
  } finally {
    await restore(page, origin)
  }
})
