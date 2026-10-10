import { expect, expectAccessible, test } from './fixtures'

test.describe('app shell', () => {
  test('renders the home page with a healthy server', async ({ page }) => {
    const health = await page.request.get('/api/v1/health')
    expect(health.ok()).toBe(true)
    await page.goto('/')
    await expect(page.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeVisible()
    await expect(page).toHaveTitle('Loreforge')
    await expectAccessible(page)
  })

  test('switches to the dark theme and remembers it', async ({ page }) => {
    await page.goto('/')
    await page.getByRole('button', { name: /^Theme/ }).click()
    await expectAccessible(page)
    await page.getByRole('menuitemradio', { name: 'Dark' }).click()
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark')
    await expectAccessible(page)

    await page.reload()
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark')
  })

  test('menus are usable with the keyboard', async ({ page, isMobile }) => {
    test.skip(isMobile, 'Keyboard navigation is checked on desktop.')
    await page.goto('/')
    await page.getByRole('button', { name: /^Theme/ }).focus()
    await page.keyboard.press('Enter')
    await expect(page.getByRole('menu')).toBeVisible()
    await page.keyboard.press('ArrowDown')
    await page.keyboard.press('ArrowDown')
    await page.keyboard.press('Enter')
    await expect(page.locator('html')).toHaveAttribute('data-theme', /^(light|dark)$/)
    await expect(page.getByRole('menu')).toBeHidden()
  })

  test('switches the interface to German', async ({ page }) => {
    await page.goto('/')
    await page.getByRole('button', { name: /Language/ }).click()
    await page.getByRole('menuitemradio', { name: 'Deutsch' }).click()
    await expect(page.getByRole('heading', { level: 1, name: 'Übersicht' })).toBeVisible()
    await expect(page.locator('html')).toHaveAttribute('lang', 'de')
    await expectAccessible(page)

    await page.reload()
    await expect(page.getByRole('heading', { level: 1, name: 'Übersicht' })).toBeVisible()
  })

  test('shows a not-found page for unknown routes', async ({ page }) => {
    await page.goto('/no/such/page')
    await expect(page.getByRole('heading', { level: 1, name: 'Page not found' })).toBeVisible()
    await expect(page).toHaveTitle('Page not found · Loreforge')
    await expectAccessible(page)
    await page.getByRole('link', { name: 'Go to the home page' }).click()
    await expect(page.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeVisible()
    await expect(page).toHaveTitle('Loreforge')
    await expect(page.locator('#main')).toBeFocused()
  })

  test('has no Sourcebooks without the optional module', async ({ page, isMobile }) => {
    // This build is made without LOREFORGE_FEATURES=rag: the page doesn't exist, even for a DM.
    await page.goto('/sourcebooks')
    await expect(page.getByRole('heading', { level: 1, name: 'Page not found' })).toBeVisible()
    await expect(page.getByRole('heading', { level: 1, name: 'Sourcebooks' })).toHaveCount(0)
    await expectAccessible(page)

    await page.goto('/')
    await expect(page.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeVisible()
    if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
    await expect(page.getByRole('link', { name: 'Home' }).first()).toBeVisible()
    await expect(page.getByRole('link', { name: 'Sourcebooks' })).toHaveCount(0)
    // Nor does the server have its API.
    expect((await page.request.get('/api/v1/rag/status')).status()).toBe(404)
  })

  test('opens the navigation drawer on phones', async ({ page, isMobile }) => {
    test.skip(!isMobile, 'The drawer only exists on narrow screens.')
    await page.goto('/')
    await page.getByRole('button', { name: 'Open navigation' }).click()
    const drawer = page.getByRole('dialog', { name: 'Navigation' })
    await expect(drawer).toBeVisible()
    await expectAccessible(page)
    await drawer.getByRole('button', { name: 'Close navigation' }).click()
    await expect(drawer).toBeHidden()
  })
})
