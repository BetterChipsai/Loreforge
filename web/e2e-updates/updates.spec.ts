import { existsSync, readFileSync } from 'node:fs'

import type { APIRequestContext, Locator, Page } from '@playwright/test'

import { expect, expectAccessible, PASSWORD, test, watchCsp } from '../e2e/fixtures'

// ADR-139, ADR-141: a DM checks for an update and installs it. The fake GitHub publishes the very
// binary under test as release 9.9.9, signed with a throwaway key the dev-tools build trusts; the
// launcher has the installed copy report 9.9.9. Every test fails on a CSP violation (fixtures).

const serverLog = process.env.LOREFORGE_E2E_UPDATES_LOG ?? ''
const fakeGitHub = process.env.LOREFORGE_E2E_UPDATES_FAKE ?? ''

/** Releases are built for Linux (glibc) on x86-64 and ARM64; elsewhere nothing installs in the app. */
const installable = process.platform === 'linux' && (process.arch === 'x64' || process.arch === 'arm64')

interface Release {
  version: string
  notes: string
}

declare global {
  interface Window {
    __beforeInstall?: boolean
  }
}

/** What the fake GitHub publishes. */
async function published(request: APIRequestContext): Promise<Release> {
  const response = await request.get(`${fakeGitHub}/control/release`)
  expect(response.ok()).toBe(true)
  return (await response.json()) as Release
}

/** The version the server reports. */
async function reported(request: APIRequestContext): Promise<string> {
  const response = await request.get('/api/v1/health')
  expect(response.ok()).toBe(true)
  return ((await response.json()) as { version: string }).version
}

/** The one-time setup link the server prints on first start (as e2e/auth.setup.ts reads it). */
function setupUrlFromLog(): string | undefined {
  if (!serverLog || !existsSync(serverLog)) return undefined
  return /(https?:\/\/\S+\/setup#token=[A-Za-z0-9_-]+)/.exec(readFileSync(serverLog, 'utf8'))?.[1]
}

/** First-run setup: the first DM account, signed in on `page` and its context. */
async function setUpTheDm(page: Page): Promise<void> {
  await expect.poll(setupUrlFromLog, { timeout: 15_000 }).toBeTruthy()
  await page.goto(setupUrlFromLog() ?? '')
  await page.getByLabel('Username').fill('gamemaster')
  await page.getByLabel('Display name').fill('The Game Master')
  await page.getByLabel('Password', { exact: true }).fill(PASSWORD)
  await page.getByLabel('Repeat the password').fill(PASSWORD)
  await page.getByRole('button', { name: 'Create DM account' }).click()
  // The recovery key is shown once before the app opens (ADR-157).
  await page.getByLabel('I saved my recovery key').check()
  await page.getByRole('button', { name: 'Continue' }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeVisible()
}

/** Admin → Updates, from the sidebar. */
async function openUpdates(page: Page): Promise<void> {
  await page.getByRole('link', { name: 'Updates', exact: true }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Updates' })).toBeVisible()
}

/** The value of a fact in the page's lists ("Version", "Installing in the app"). */
function fact(page: Page, label: string): Locator {
  return page
    .locator('dl > div')
    .filter({ has: page.locator('dt', { hasText: new RegExp(`^${label}$`) }) })
    .locator('dd')
}

/** Checks for updates and waits for the release the fake GitHub publishes. */
async function checkFinds(page: Page, release: Release): Promise<void> {
  await page.getByRole('button', { name: 'Check for updates' }).click()
  await expect(
    page.getByRole('heading', { level: 2, name: `Version ${release.version} is available` }),
  ).toBeVisible()
  await expect(page.getByRole('status').filter({ hasText: 'A newer release is available.' })).toBeVisible()
  // The sidebar's link has its badge from the same answer.
  await expect(page.getByRole('link', { name: 'Updates (update available)' })).toBeVisible()
}

/** Whether the page is wider than the window, so that it scrolls sideways. */
function scrollsSideways(page: Page): Promise<boolean> {
  return page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)
}

// The server log of a failed run, which says what the install and the restart did.
// eslint-disable-next-line no-empty-pattern -- Playwright hooks take their fixtures destructured.
test.afterEach(async ({}, testInfo) => {
  if (testInfo.status !== testInfo.expectedStatus && existsSync(serverLog)) {
    await testInfo.attach('server.log', { path: serverLog, contentType: 'text/plain' })
  }
})

test('a DM checks for an update and installs it, and open pages ask to reload', async ({
  page,
  context,
  request,
}) => {
  test.skip(!installable, 'Releases are built for Linux on x86-64 and ARM64 only (the next test).')
  const release = await published(request)
  await setUpTheDm(page)
  const current = await reported(page.request)
  expect(current).not.toBe(release.version)

  // The DM sees the running version, and checks.
  await openUpdates(page)
  await expect(fact(page, 'Version')).toHaveText(current)
  await expect(fact(page, 'Installing in the app')).toHaveText('Possible on this server')
  await expect(page.getByText('Not checked yet.')).toBeVisible()
  await checkFinds(page, release)

  // The notes come from the signed manifest, as plain text: line breaks kept, markup shown as
  // written. The fake serves http, and the page links only to an https release page.
  const notes = page.getByText('Shown as text', { exact: false })
  await expect(notes).toBeVisible()
  expect(await notes.innerText()).toBe(release.notes)
  await expect(notes.locator('b')).toHaveCount(0)
  await expect(page.getByRole('link', { name: 'Release page' })).toHaveCount(0)
  await expectAccessible(page)
  // On a phone the long address in the notes wraps, and the page never scrolls sideways.
  const desktop = page.viewportSize()
  await page.setViewportSize({ width: 360, height: 780 })
  await expect(notes).toBeVisible()
  expect(await scrollsSideways(page)).toBe(false)
  if (desktop) await page.setViewportSize(desktop)

  // Another tab, open before the install.
  const other = await context.newPage()
  const otherCsp = await watchCsp(other)
  await other.goto('/')
  await expect(other.getByRole('heading', { level: 1, name: 'Dashboard' })).toBeVisible()
  const banner = other.getByRole('region', { name: 'Server updated' })
  await expect(banner).toHaveCount(0)

  // The DM installs, and confirms. Both tabs mark their document, to tell when one reloaded.
  for (const tab of [page, other]) {
    await tab.evaluate(() => {
      window.__beforeInstall = true
    })
  }
  await page.bringToFront()
  await page.getByRole('button', { name: 'Install update' }).click()
  const dialog = page.getByRole('dialog', { name: `Install version ${release.version}?` })
  await expect(dialog).toContainText('makes a backup first')
  await expectAccessible(page)
  // Waited for from the confirmation on; a test that fails before then leaves nothing pending.
  const reloaded = page.waitForEvent('load', { timeout: 120_000 }).then(
    () => true,
    (error: unknown) => error,
  )
  await dialog.getByRole('button', { name: 'Install update' }).click()

  // The install shows its steps; the fake holds the download halfway until the page has shown it.
  await expect(dialog).toBeHidden()
  await expect(
    page.getByRole('heading', { level: 2, name: `Installing version ${release.version}` }),
  ).toBeVisible()
  await expect(page.locator('li[aria-current="step"]')).toHaveText('Download the new version', {
    timeout: 15_000,
  })
  await expect(page.getByText(/^Step \d+ of \d+: Download the new version$/)).toBeVisible()
  await expect(page.getByRole('progressbar', { name: 'Download' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Check for updates' })).toBeDisabled()
  await expectAccessible(page)
  expect((await request.post(`${fakeGitHub}/control/continue`)).ok()).toBe(true)

  // The server restarts into 9.9.9; the page reloads by itself once it answers, and says so.
  expect(await reloaded).toBe(true)
  await expect(page.getByText(`Updated from ${current} to ${release.version}.`)).toBeVisible({
    timeout: 30_000,
  })
  expect(await page.evaluate(() => window.__beforeInstall)).toBeUndefined()
  await expect(fact(page, 'Version')).toHaveText(release.version)
  expect(await reported(page.request)).toBe(release.version)
  // What the check found runs now: nothing newer is offered, and the last check says so.
  await expect(page.getByRole('heading', { name: /is available$/ })).toHaveCount(0)
  await expect(page.getByRole('status').filter({ hasText: 'This is the latest release.' })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Updates', exact: true })).toBeVisible()
  // The page loaded from the new version: it doesn't ask to reload.
  await expect(page.getByRole('region', { name: 'Server updated' })).toHaveCount(0)
  await expectAccessible(page)

  // The other tab asks to reload after its next request, and never reloads by itself.
  await other.bringToFront()
  await other.getByRole('link', { name: 'Settings', exact: true }).click()
  await expect(other.getByRole('heading', { level: 1, name: 'Settings' })).toBeVisible()
  await expect(banner).toBeVisible()
  await expect(banner).toContainText('was updated. Reload to continue.')
  expect(await other.evaluate(() => window.__beforeInstall)).toBe(true)
  await expectAccessible(other)
  await Promise.all([other.waitForEvent('load'), banner.getByRole('button', { name: 'Reload' }).click()])
  await expect(other.getByRole('heading', { level: 1, name: 'Settings' })).toBeVisible()
  await expect(banner).toHaveCount(0)
  expect(await otherCsp(), 'Content-Security-Policy violations in the other tab').toEqual([])
})

test('where no release is built, a check finds the update but it is not installed', async ({
  page,
  request,
}) => {
  test.skip(installable, 'This platform installs updates (the test before).')
  const release = await published(request)
  await setUpTheDm(page)
  await openUpdates(page)
  await expect(fact(page, 'Installing in the app')).toHaveText('Not on this platform')
  await checkFinds(page, release)
  // This server isn't the image: it is told to update the way it was installed, not to pull one.
  await expect(
    page.getByText(
      'Updates can be installed in the app only in the Docker image on Linux, on x86-64 or ARM64. Update this server the way you installed it.',
    ),
  ).toBeVisible()
  await expect(page.getByText(/docker compose pull/)).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Install update' })).toHaveCount(0)
  await expectAccessible(page)
})
