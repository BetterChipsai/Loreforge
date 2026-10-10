import type { Locator, Page } from '@playwright/test'

import { expect } from '../e2e/fixtures'

/** Opens Sourcebooks from the sidebar (the drawer on phones), as a DM does. */
export async function openSourcebooks(page: Page, isMobile: boolean): Promise<void> {
  await page.goto('/')
  if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
  await page.getByRole('link', { name: 'Sourcebooks' }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Sourcebooks' })).toBeVisible()
  await expect(page.getByRole('region', { name: 'Library status' })).toContainText('The library is ready.')
}

/** Asks the library something in the Ask tab. */
export async function ask(page: Page, message: string): Promise<void> {
  const box = page.getByRole('textbox', { name: 'Your question' })
  await box.fill(message)
  await box.press('Enter')
}

/** Waits until an image has actually loaded (not just been inserted). */
export async function expectLoaded(image: Locator): Promise<void> {
  await expect(image).toBeVisible()
  await expect
    .poll(() => image.evaluate((element: HTMLImageElement) => (element.complete ? element.naturalWidth : 0)))
    .toBeGreaterThan(0)
}
