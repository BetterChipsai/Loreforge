import { expect, test } from '../e2e/fixtures'

// Admin → Modules switches Sourcebooks off and on at runtime (ADR-147). Off, the module is gone as
// in a build without it: no link, its page says so, and its routes answer 404.

test('a DM switches Sourcebooks off and on again', async ({ page, isMobile }, testInfo) => {
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const openNavigation = async () => {
    if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
  }
  const closeNavigation = async () => {
    if (isMobile) await page.keyboard.press('Escape')
  }

  try {
    await page.goto('/admin/modules')
    const toggle = page.getByRole('switch', { name: 'Use Sourcebooks' })
    await expect(toggle).toHaveAttribute('aria-checked', 'true')
    // The service was set up by hand, so there is nothing to install or uninstall here.
    const card = page.getByRole('region', { name: 'Sourcebooks' })
    await expect(card.getByRole('button', { name: /install/i })).toHaveCount(0)

    await toggle.click()
    await expect(toggle).toHaveAttribute('aria-checked', 'false')
    await openNavigation()
    await expect(page.getByRole('link', { name: 'Modules' })).toBeVisible()
    await expect(page.getByRole('link', { name: 'Sourcebooks' })).toHaveCount(0)
    await closeNavigation()

    const status = await page.request.get('/api/v1/rag/status')
    expect(status.status()).toBe(404)
    expect(((await status.json()) as { error: { code: string } }).error.code).toBe('not_found')

    await page.goto('/sourcebooks')
    await expect(page.getByText('Sourcebooks is switched off')).toBeVisible()
    await expect(page.getByRole('tablist', { name: 'Sourcebooks' })).toHaveCount(0)
    await page.getByRole('link', { name: 'Open modules' }).click()

    await expect(toggle).toHaveAttribute('aria-checked', 'false')
    await toggle.click()
    await expect(toggle).toHaveAttribute('aria-checked', 'true')
    await openNavigation()
    await page.getByRole('link', { name: 'Sourcebooks' }).click()
    await expect(page.getByRole('heading', { level: 1, name: 'Sourcebooks' })).toBeVisible()
    await expect(page.getByRole('tablist', { name: 'Sourcebooks' })).toBeVisible()
  } finally {
    // The other specs share this server: leave the module on whatever happened above.
    await page.request.put('/api/v1/admin/modules/sourcebooks', {
      data: { enabled: true },
      headers: { Origin: origin },
    })
  }
})
