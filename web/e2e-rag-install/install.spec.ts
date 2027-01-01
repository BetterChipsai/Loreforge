import type { Page } from '@playwright/test'

import { expect, expectAccessible, test } from '../e2e/fixtures'

// Admin → Modules installs and uninstalls Sourcebooks and the Assistant's model server with the
// module manager (ADR-163), here a fake (fake-modman.mjs) that runs each job in seconds. Both need
// the model server: the first brings it, and it stays until the last of them goes.

const path = (key: string) => `/api/v1/admin/modules/${key}`

/** Waits until no job runs, then leaves the module uninstalled, with nothing kept. */
async function restore(page: Page, origin: string, key: string) {
  const settled = async () => {
    const now = (await (await page.request.get(`${path(key)}/installer`)).json()) as {
      state?: string
      job?: { state: string }
    }
    return now.job?.state === 'running' ? 'running' : (now.state ?? 'none')
  }
  await expect.poll(settled, { timeout: 20_000 }).not.toBe('running')
  if ((await settled()) !== 'notInstalled') {
    await page.request.post(`${path(key)}/uninstall`, {
      data: { deleteLibrary: true, deleteModels: true },
      headers: { Origin: origin },
    })
    await expect.poll(settled, { timeout: 20_000 }).toBe('notInstalled')
  }
}

/** Whether the chat can be asked now, as the server tells everyone. */
async function available(page: Page): Promise<boolean> {
  const status = (await (await page.request.get('/api/v1/chat/status')).json()) as { available: boolean }
  return status.available
}

test('a DM installs Sourcebooks and the Assistant, which share the model server, and uninstalls both', async ({
  page,
}, testInfo) => {
  test.setTimeout(120_000)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  try {
    await page.goto('/admin/modules')
    const books = page.getByRole('region', { name: 'Sourcebooks' })
    const assistant = page.getByRole('region', { name: 'Assistant', exact: true })
    const booksOn = books.getByRole('switch', { name: 'Use Sourcebooks' })
    const assistantOn = assistant.getByRole('switch', { name: 'Use the Assistant' })

    await test.step('install Sourcebooks: the check first, then the steps, then on', async () => {
      await expect(books.getByText('Not installed on this server.')).toBeVisible()
      await expect(booksOn).toHaveCount(0)
      await books.getByRole('button', { name: 'Install Sourcebooks' }).click()
      const install = page.getByRole('dialog', { name: 'Install Sourcebooks?' })
      await expect(install).toContainText('Version 1.0.0.')
      await expect(install).toContainText('Needs about 44 GB of disk space; 120 GB is free.')
      await expectAccessible(page)
      await install.getByRole('button', { name: 'Install', exact: true }).click()
      await expect(install).toBeHidden()
      const steps = books.getByRole('list', { name: 'Steps' })
      const download = steps.getByRole('listitem').filter({ hasText: 'Download the language model' })
      await expect(download).toContainText('50%', { timeout: 15_000 })
      await expect(books.getByText('Version 1.0.0 is installed.')).toBeVisible({ timeout: 15_000 })
      await expect(booksOn).toHaveAttribute('aria-checked', 'true')
      expect((await page.request.get('/api/v1/rag/status')).status()).toBe(200)
    })

    await test.step('install the Assistant: it uses the model server that is there', async () => {
      await expect(assistant.getByText('No model server is set up.')).toBeVisible()
      await expect(assistantOn).toBeDisabled()
      expect(await available(page)).toBe(false)
      await assistant.getByRole('button', { name: 'Install the model server' }).click()
      const install = page.getByRole('dialog', { name: 'Install the Assistant’s model server?' })
      await expect(install).toContainText('The model server is shared with other modules: Sourcebooks.')
      await expect(install).toContainText('chat answers can take minutes')
      await expectAccessible(page)
      await install.getByRole('button', { name: 'Install', exact: true }).click()
      await expect(install).toBeHidden()
      await expect(assistant.getByText('Version 0.40.22 is installed.')).toBeVisible({ timeout: 15_000 })
      await expect(assistantOn).toHaveAttribute('aria-checked', 'true')
      await expect(assistant.getByText(/The module manager installed the model server at/)).toBeVisible()
      await expect.poll(async () => await available(page)).toBe(true)
      // Each card names the other.
      await expect(assistant.getByText(/shared with other modules: Sourcebooks\. It stays/)).toBeVisible()
      await expect(books.getByText(/shared with other modules: Assistant\. It stays/)).toBeVisible()
      await expectAccessible(page)
    })

    await test.step('uninstall Sourcebooks, keeping its library: the model server stays', async () => {
      await books.getByRole('button', { name: 'Uninstall' }).click()
      const remove = page.getByRole('dialog', { name: 'Uninstall Sourcebooks?' })
      await expect(remove.getByRole('checkbox', { name: /Also delete the library/ })).not.toBeChecked()
      await expect(remove).toContainText('because other modules need them: Assistant.')
      await remove.getByRole('button', { name: 'Uninstall' }).click()
      await expect(remove).toBeHidden()
      const steps = books.getByRole('list', { name: 'Steps' })
      await expect(steps).toContainText('kept, another module uses it')
      await expect(booksOn).toHaveCount(0)
      await expect(books.getByText('Not installed on this server.')).toBeVisible({ timeout: 15_000 })
      expect((await page.request.get('/api/v1/rag/status')).status()).toBe(404)
      await expect(assistantOn).toHaveAttribute('aria-checked', 'true')
      expect(await available(page)).toBe(true)
    })

    await test.step('uninstall the Assistant: nothing needs the model server now', async () => {
      await assistant.getByRole('button', { name: 'Uninstall' }).click()
      const remove = page.getByRole('dialog', { name: 'Uninstall the Assistant’s model server?' })
      const models = remove.getByRole('checkbox', { name: /Also delete the downloaded models/ })
      await expect(models).toBeEnabled()
      await expectAccessible(page)
      await models.check()
      await remove.getByRole('button', { name: 'Uninstall' }).click()
      await expect(remove).toBeHidden()
      await expect(assistant.getByText('Not installed on this server.')).toBeVisible({ timeout: 15_000 })
      await expect(assistantOn).toHaveAttribute('aria-checked', 'false')
      await expect.poll(async () => await available(page)).toBe(false)
      // The library that stayed is said before the next install.
      await books.getByRole('button', { name: 'Install Sourcebooks' }).click()
      await expect(page.getByRole('dialog', { name: 'Install Sourcebooks?' })).toContainText(
        'The module’s data already on this server is kept.',
      )
    })
  } finally {
    // The specs share one server and run on two screen sizes: each starts with nothing installed.
    await restore(page, origin, 'sourcebooks')
    await restore(page, origin, 'assistant')
  }
})
