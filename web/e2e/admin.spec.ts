import { readFileSync } from 'node:fs'

import { expect, expectAccessible, test } from './fixtures'

// SPEC §10 admin → settings and backup/export (M8).
test('the DM reads the settings and downloads a backup and the export', async ({ page, isMobile }) => {
  await page.goto('/')
  if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
  await page.getByRole('link', { name: 'Settings', exact: true }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Settings' })).toBeVisible()
  await expect(page.getByText('Address (PUBLIC_URL)')).toBeVisible()
  await expect(page.getByRole('heading', { level: 2, name: 'Disk use' })).toBeVisible()
  await expect(page.getByText('Update checks (UPDATE_CHECK)')).toBeVisible()
  await expectAccessible(page)

  await page.goto('/admin/backup')
  await expect(page.getByRole('heading', { level: 1, name: 'Backup & export' })).toBeVisible()
  await expectAccessible(page)

  const [backup] = await Promise.all([
    page.waitForEvent('download'),
    page.getByRole('link', { name: 'Download backup' }).click(),
  ])
  expect(backup.suggestedFilename()).toMatch(/^loreforge-backup-\d{8}-\d{6}\.tar$/)
  const archive = readFileSync(await backup.path())
  // A tar's first entry is the manifest; "ustar" marks the header format at offset 257.
  expect(archive.subarray(0, 11).toString()).toBe('BACKUP.json')
  expect(archive.subarray(257, 262).toString()).toBe('ustar')

  const [exported] = await Promise.all([
    page.waitForEvent('download'),
    page.getByRole('link', { name: 'Download export' }).click(),
  ])
  expect(exported.suggestedFilename()).toMatch(/^loreforge-export-\d{8}-\d{6}\.json$/)
  const document = JSON.parse(readFileSync(await exported.path(), 'utf8')) as {
    format: string
    tables: Record<string, unknown[]>
  }
  expect(document.format).toBe('export')
  expect(document.tables.users!.length).toBeGreaterThan(0)
})

// ADR-139: the Updates page shows what the server knows; opening it never makes the server ask
// GitHub, so the test doesn't check (that would reach GitHub).
test('the DM opens the Updates page from the sidebar', async ({ page, isMobile }) => {
  await page.goto('/')
  if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
  await page.getByRole('link', { name: 'Updates', exact: true }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Updates' })).toBeVisible()
  await expect(page.getByRole('heading', { level: 2, name: 'Check for updates' })).toBeVisible()
  await expect(page.getByText('Not checked yet.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Check for updates' })).toBeEnabled()
  await expectAccessible(page)
})

// ADR-155, ADR-158: the Assistant's card on Modules. This server has no OLLAMA_URL and no module
// manager (no MODMAN_URL), so nothing is set up: the card says how to start the manager and has no
// install button, and the cloud model is off with its warning.
test('the Assistant card on Modules is off and can’t reach the module manager', async ({ page }) => {
  await page.goto('/admin/modules')
  const card = page.getByRole('region', { name: 'Assistant', exact: true })
  await expect(card.getByRole('switch', { name: 'Use the Assistant' })).toHaveAttribute(
    'aria-checked',
    'false',
  )
  await expect(card.getByText('No model server is set up.')).toBeVisible()
  await expect(card.getByText(/Loreforge can’t reach the module manager on this server/)).toBeVisible()
  await expect(card.getByText('docker compose up -d --build', { exact: true })).toBeVisible()
  await expect(
    card.getByText('docker compose logs --tail 40 module-manager loreforge', { exact: true }),
  ).toBeVisible()
  await expect(card.getByRole('button', { name: /Install/ })).toHaveCount(0)
  const cloud = card.getByRole('region', { name: 'Cloud model' })
  await expect(cloud.getByRole('switch', { name: 'Use the Claude API' })).toHaveAttribute(
    'aria-checked',
    'false',
  )
  await expect(cloud.getByRole('status')).toContainText('sends text outside your network to Anthropic')
  await expect(cloud.getByLabel('API key')).toHaveAttribute('type', 'password')
  await expectAccessible(page)
})
