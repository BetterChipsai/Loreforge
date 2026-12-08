import type { Page } from '@playwright/test'

import { expect, expectAccessible, test } from '../e2e/fixtures'

// ADR-155: the Assistant has a master switch. Off, its link is gone and the Sourcebooks page gets
// its Ask tab back, the one way to ask the books in prose then (the tab goes only once the Assistant
// can be asked, B.15). The switch is turned on again whatever happens: the other spec of this suite
// needs the Assistant.

const MODULE = '/api/v1/admin/modules/assistant'

/** Whether the chat can be asked now, as the server tells everyone. */
async function available(page: Page): Promise<boolean> {
  const status = (await (await page.request.get('/api/v1/chat/status')).json()) as { available: boolean }
  return status.available
}

test('switched off, the Assistant is gone and Sourcebooks keeps its Ask tab', async ({
  page,
  isMobile,
}, testInfo) => {
  test.setTimeout(60_000)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  try {
    await page.goto('/admin/modules')
    const card = page.getByRole('region', { name: 'Assistant', exact: true })
    const toggle = card.getByRole('switch', { name: 'Use the Assistant' })
    await expect(toggle).toHaveAttribute('aria-checked', 'true')
    // The host set OLLAMA_URL: the card says so, and offers no install.
    await expect(card.getByText(/The host set OLLAMA_URL, so the Assistant uses 127\.0\.0\.1/)).toBeVisible()
    await expect(
      card.getByText(
        'The host set OLLAMA_URL, so the Assistant uses that server and the module manager does not install one.',
      ),
    ).toBeVisible()
    await expect(card.getByRole('button', { name: 'Install the model server' })).toHaveCount(0)
    await expect(card.getByRole('switch', { name: 'Use the Claude API' })).toHaveAttribute(
      'aria-checked',
      'false',
    )

    await toggle.click()
    await expect(toggle).toHaveAttribute('aria-checked', 'false')
    await expect.poll(async () => await available(page)).toBe(false)

    await page.goto('/')
    if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
    await expect(page.getByRole('link', { name: 'Assistant' })).toHaveCount(0)

    await page.goto('/sourcebooks')
    await expect(page.getByRole('tab', { name: 'Ask' })).toBeVisible()
    await expect(page.getByRole('link', { name: 'Open the Assistant' })).toHaveCount(0)
    await expectAccessible(page)
  } finally {
    const response = await page.request.put(MODULE, { data: { enabled: true }, headers: { Origin: origin } })
    expect(response.ok(), await response.text()).toBe(true)
  }
  await page.goto('/sourcebooks')
  await expect(page.getByRole('link', { name: 'Open the Assistant' })).toBeVisible()
  await expect(page.getByRole('tab', { name: 'Ask' })).toHaveCount(0)
})
