import { expect, expectAccessible, test } from './fixtures'
import { invitePlayer } from './players'

const INITIALIZE = {
  jsonrpc: '2.0',
  id: 1,
  method: 'initialize',
  params: {
    protocolVersion: '2025-06-18',
    capabilities: {},
    clientInfo: { name: 'e2e', version: '0' },
  },
}

// AI agent tokens (ADR-144): the DM switches access on, creates a token, uses it and revokes it.
test('the DM creates an agent token, uses it on /mcp and revokes it', async ({
  page,
  request,
  playwright,
  browser,
  isMobile,
  baseURL,
}, testInfo) => {
  const suffix = testInfo.project.name
  const tokenName = `Desk ${suffix}`

  await page.goto('/admin/modules')
  await expect(page.getByRole('heading', { level: 1, name: 'Modules' })).toBeVisible()
  const toggle = page.getByRole('switch', { name: /Allow AI agents/ })
  await expect(toggle).toBeEnabled()
  if ((await toggle.getAttribute('aria-checked')) !== 'true') await toggle.click()
  await expect(toggle).toHaveAttribute('aria-checked', 'true')
  await expectAccessible(page)

  // Leave agent access off afterwards: it is off by default and other specs may rely on that.
  const anonymous = await playwright.request.newContext({ baseURL: baseURL ?? 'http://localhost:8080' })
  try {
    await page.goto('/account')
    await page.getByLabel('Name', { exact: true }).fill(tokenName)
    await page.getByRole('button', { name: 'Create token' }).click()
    await expect(page.getByText('Token created. Copy it now: it is shown only once.')).toBeVisible()
    const secret = await page.getByLabel('Token', { exact: true }).inputValue()
    expect(secret).toMatch(/^lf_[A-Za-z0-9_-]{43}$/)
    await expectAccessible(page)

    // `anonymous` has no cookies, so only the bearer token can authenticate.
    const call = () =>
      anonymous.post('/mcp', {
        headers: {
          Authorization: `Bearer ${secret}`,
          Accept: 'application/json, text/event-stream',
          'Content-Type': 'application/json',
        },
        data: INITIALIZE,
      })
    expect((await call()).status()).toBe(200)

    await page.getByRole('button', { name: 'Done' }).click()
    await expect(page.getByLabel('Token', { exact: true })).toHaveCount(0)
    await page.reload()
    await expect(page.getByText(tokenName)).toBeVisible()

    await page.getByRole('button', { name: `Revoke the token ${tokenName}` }).click()
    await page.getByRole('dialog').getByRole('button', { name: 'Revoke' }).click()
    await expect(page.getByText(tokenName)).toHaveCount(0)
    expect((await call()).status()).toBe(401)

    // Players have no Modules link.
    if (!isMobile) {
      const player = await invitePlayer(
        request,
        browser,
        testInfo,
        baseURL ?? 'http://localhost:8080',
        `agent-${suffix}-${Date.now().toString(36)}`,
        `Agent ${suffix}`,
      )
      const playerPage = await player.context.newPage()
      await playerPage.goto('/')
      await expect(playerPage.getByRole('link', { name: 'Modules' })).toHaveCount(0)
      await player.context.close()
    }
  } finally {
    await anonymous.dispose()
    await page.goto('/admin/modules')
    const off = page.getByRole('switch', { name: /Allow AI agents/ })
    // The switch reads "off" and is disabled until the state has loaded.
    await expect(off).toBeEnabled()
    if ((await off.getAttribute('aria-checked')) === 'true') await off.click()
    await expect(off).toHaveAttribute('aria-checked', 'false')
  }
})
