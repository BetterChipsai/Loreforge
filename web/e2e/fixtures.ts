import AxeBuilder from '@axe-core/playwright'
import { test as base, expect, type Page } from '@playwright/test'

declare global {
  interface Window {
    __cspViolations?: string[]
  }
}

/**
 * Every test fails if the page reports a Content-Security-Policy violation (ADR-032): the CSP is
 * part of the product, so a blocked style or script is a bug even when nothing looks broken.
 */
export const test = base.extend<{ cspGuard: void }>({
  cspGuard: [
    async ({ page }, use) => {
      await page.addInitScript(() => {
        window.__cspViolations = []
        document.addEventListener('securitypolicyviolation', (event) => {
          window.__cspViolations?.push(`${event.violatedDirective}: ${event.blockedURI || 'inline'}`)
        })
      })
      const consoleViolations: string[] = []
      page.on('console', (message) => {
        if (message.type() === 'error' && /Content Security Policy/i.test(message.text())) {
          consoleViolations.push(message.text())
        }
      })

      await use()

      const reported = page.isClosed()
        ? []
        : await page.evaluate(() => window.__cspViolations ?? []).catch(() => [])
      expect([...reported, ...consoleViolations], 'Content-Security-Policy violations').toEqual([])
    },
    { auto: true },
  ],
})

export { expect }

/** Fails on serious or critical WCAG 2.2 A/AA violations (SPEC §10 quality floor). */
export async function expectAccessible(page: Page) {
  // Audit the settled page: mid-transition opacity blends colours and skews contrast results.
  await page.evaluate(async () => {
    await Promise.all(document.getAnimations().map((animation) => animation.finished))
  })
  const results = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
    .analyze()
  const serious = results.violations
    .filter((violation) => violation.impact === 'serious' || violation.impact === 'critical')
    .map((violation) => `${violation.id}: ${violation.help} (${violation.nodes.length} nodes)`)
  expect(serious, 'accessibility violations').toEqual([])
}
